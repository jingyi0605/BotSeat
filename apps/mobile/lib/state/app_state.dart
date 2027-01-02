import 'dart:async';

import 'package:flutter/services.dart';
import 'package:flutter/widgets.dart';

import '../design_system/bot_avatar.dart';
import '../design_system/branding_watermark.dart';
import '../features/updates/app_update_service.dart';
import '../features/updates/update_indicator.dart';
import '../design_system/glass_quality_controller.dart';
import '../design_system/haptics.dart';
import '../design_system/responsive_layout.dart';
import '../design_system/theme_tokens.dart';
import '../l10n/app_strings.dart';
import 'enterprise_branding.dart';
import 'models.dart';
import 'seed_data.dart';
import '../design_system/enterprise_watermark_overlay.dart';
import 'enterprise_policy.dart';

export 'enterprise_branding.dart';
export 'models.dart';
export 'seed_data.dart';

/// Reactive app-wide state shared by every screen. Preferences, active
/// space / connection and the in-memory domain lists live here; Step 5 swaps
/// seed data for Rust Core FFI results through the `apply*` methods.
class AppController extends ChangeNotifier {
  AppController({
    AppSeed? seed,
    ThemePreference themePreference = ThemePreference.system,
    AccentColor accent = AccentColor.black,
    DisplayMode displayMode = DisplayMode.normal,
    AppLocale locale = AppLocale.zh,
    bool hapticsEnabled = true,
    bool reduceGlass = false,
    ConnectionMode connectionMode = ConnectionMode.preview,
    bool signedIn = true,
    MobileAppUpdateService? appUpdates,
  })  : _themePreference = themePreference,
        appUpdates = appUpdates ?? MobileAppUpdateService(),
        _accent = accent,
        _displayMode = displayMode,
        _hapticsEnabled = hapticsEnabled,
        _connectionMode = connectionMode,
        localeController = AppLocaleController(locale),
        glassQuality = GlassQualityController(reduceTransparencyAndMotion: reduceGlass) {
    final s = seed ?? AppSeed.preview();
    _user = signedIn ? s.user : null;
    _spaces = List<SavedSpace>.of(s.spaces);
    _activeSpaceId = _spaces.isEmpty ? null : _spaces.first.id;
    _serverUrl = _spaces.isEmpty ? '' : _spaces.first.serverUrl;
    _bots = List<BotProfile>.of(s.bots);
    _conversations = List<ConversationSummary>.of(s.conversations);
    _messages = List<ChatMessage>.of(s.messages);
    _needsMe = List<NeedsMeItem>.of(s.needsMe);
    _todos = List<NeedsMeItem>.of(s.todos);
    _outcomes = List<OutcomeSummary>.of(s.outcomes);
    _outcomeStats = s.outcomeStats;
    _events = List<CalendarEvent>.of(s.events);
    _library = List<LibraryEntry>.of(s.library);
    _plugins = List<PluginItem>.of(s.plugins);
    _communityPlugins = List<OnlineMarketplaceApp>.of(s.communityPlugins);
    _onlineMarketApps = List<OnlineMarketplaceApp>.of(s.onlineMarketApps);
    _pluginSources = List<PluginSourceSummary>.of(s.pluginSources);
    _routines = List<RoutineItem>.of(s.routines);
    _memories = List<BotMemory>.of(s.memories);
    _tasks = List<ActiveTask>.of(s.tasks);
    _runLogs = <String, List<ActivityRunRecord>>{
      for (final entry in s.runLogs.entries) entry.key: List<ActivityRunRecord>.of(entry.value),
    };
    _runDetails = Map<String, ActivityRunDetail>.of(s.runDetails);
    _computers = List<CloudComputerInfo>.of(s.computers);
    _providers = List<ModelProviderSummary>.of(s.providers);
    _tokenUsage = s.tokenUsage;
    _settings = s.settings;
    Haptics.instance.enabled = hapticsEnabled;
    localeController.addListener(notifyListeners);
    glassQuality.addListener(notifyListeners);
    this.appUpdates.addListener(_onAppUpdatesChanged);
  }

  String? _appUpdateSignature;

  /// Rebuilds app-wide listeners only when the visible update answer changes,
  /// not on every download progress tick.
  void _onAppUpdatesChanged() {
    final next = updateIndicator.tipKey;
    if (next == _appUpdateSignature) return;
    _appUpdateSignature = next;
    notifyListeners();
  }

  /// Aggregated app + server update indicator for the lower-left dot, tip bubble and
  /// the Settings entry.
  UpdateIndicatorState get updateIndicator => computeUpdateIndicator(
        appUpdates: appUpdates,
        settings: _settings,
        serverConnected: isLive && !isEnterprise,
      );

  /// Locale lives in its own notifier so string-only rebuilds stay cheap.
  final AppLocaleController localeController;

  /// Android client update state shared by the lower-left tag and the Updates sheet.
  final MobileAppUpdateService appUpdates;

  /// Starts background client update checks (Android only; no-op elsewhere).
  void startAppUpdateChecks() {
    appUpdates.start(
      channel: () => _settings.updateChannel,
      fallbackVersion: () => _settings.appVersion,
      onInstalledVersion: (version) {
        if (_settings.appVersion != version) {
          updateSettings((cur) => cur.copyWith(appVersion: version));
        }
      },
    );
  }

  /// User-controlled inputs of the glass quality decision.
  final GlassQualityController glassQuality;

  // ---------------------------------------------------------------------------
  // Preferences
  // ---------------------------------------------------------------------------

  static const defaultPersonalName = LocalizedText('个人空间', 'Personal');

  String get personalSpaceName {
    final space = activeSpace;
    if (space == null || space.isEnterprise || space.name == defaultPersonalName) return '';
    return space.name.en;
  }

  bool automaticTimeZone = true;
  bool preferenceSaveFailed = false;

  void setPreferenceSaveFailed(bool failed) =>
      _set(() => preferenceSaveFailed = failed, preferenceSaveFailed != failed);

  void resetAccountPreferences() {
    automaticTimeZone = true;
    preferenceSaveFailed = false;
    _accent = AccentColor.black;
    _settings = const AppSettingsValues.empty();
    notifyListeners();
  }

  void applyAccountPreferences(Map<String, dynamic> value) {
    if (value.containsKey('accent')) {
      _accent = AccentColor.values.where((c) => c.name == value['accent']).firstOrNull ?? AccentColor.black;
    }
    if (value.containsKey('streamBotReplies')) {
      _settings = _settings.copyWith(streamReplies: value['streamBotReplies'] != false);
    } else if (value.containsKey('stream_bot_replies')) {
      _settings = _settings.copyWith(streamReplies: value['stream_bot_replies'] != false);
    }
    if (value.containsKey('spaceName')) {
      final space = activeSpace;
      if (space != null && !space.isEnterprise) {
        final personalSpaceName = (value['spaceName'] as String? ?? '').trim();
        final index = _spaces.indexWhere((s) => s.id == space.id);
        if (index >= 0) {
          _spaces[index] = SavedSpace(
            id: space.id,
            kind: space.kind,
            serverUrl: space.serverUrl,
            name: personalSpaceName.isEmpty ? defaultPersonalName : LocalizedText.same(personalSpaceName),
          );
        }
      }
    }
    notifyListeners();
  }

  ThemePreference _themePreference;
  AccentColor _accent;
  DisplayMode _displayMode;
  bool _hapticsEnabled;

  ThemePreference get themePreference => _themePreference;
  set themePreference(ThemePreference value) => _set(() => _themePreference = value, _themePreference != value);

  AccentColor get accent => _accent;
  set accent(AccentColor value) => _set(() => _accent = value, _accent != value);

  DisplayMode get displayMode => _displayMode;
  set displayMode(DisplayMode value) => _set(() => _displayMode = value, _displayMode != value);

  AppLocale get locale => localeController.locale;
  set locale(AppLocale value) => localeController.locale = value;
  void toggleLocale() => localeController.toggle();

  bool get hapticsEnabled => _hapticsEnabled;
  set hapticsEnabled(bool value) {
    Haptics.instance.enabled = value;
    _set(() => _hapticsEnabled = value, _hapticsEnabled != value);
  }

  /// In-app "降低透明度与动效".
  bool get reduceGlass => glassQuality.reduceTransparencyAndMotion;
  set reduceGlass(bool value) => glassQuality.reduceTransparencyAndMotion = value;

  Brightness resolveBrightness(Brightness platform) {
    final branding = enterpriseBranding;
    final effectivePref = (branding != null && !branding.allowUserThemeOverride)
        ? switch (branding.defaultAppearance) {
            'light' => ThemePreference.light,
            'dark' => ThemePreference.dark,
            _ => ThemePreference.system,
          }
        : _themePreference;
    switch (effectivePref) {
      case ThemePreference.system:
        return platform;
      case ThemePreference.light:
        return Brightness.light;
      case ThemePreference.dark:
        return Brightness.dark;
    }
  }

  AccentColor get effectiveAccent {
    final branding = enterpriseBranding;
    if (branding != null && !branding.allowUserThemeOverride) {
      switch (branding.accentColor) {
        case 'blue':
          return AccentColor.blue;
        case 'purple':
          return AccentColor.purple;
        case 'green':
          return AccentColor.green;
        case 'black':
          return AccentColor.black;
      }
    }
    return _accent;
  }

  // ---------------------------------------------------------------------------
  // Session, spaces and connection
  // ---------------------------------------------------------------------------

  AppUser? _user;
  late List<SavedSpace> _spaces;
  String? _activeSpaceId;
  String _serverUrl = '';
  ConnectionMode _connectionMode;
  bool _enterpriseFailClosed = false;

  AppUser? get user => _user;
  bool get isSignedIn => _user != null;
  List<SavedSpace> get savedSpaces => List<SavedSpace>.unmodifiable(_spaces);
  SavedSpace? get activeSpace {
    for (final s in _spaces) {
      if (s.id == _activeSpaceId) return s;
    }
    return null;
  }

  SpaceKind get activeSpaceKind => activeSpace?.kind ?? SpaceKind.personal;
  bool get isEnterprise => activeSpaceKind == SpaceKind.enterprise;
  String? get enterpriseName => isEnterprise ? activeSpace?.enterpriseName : null;
  String get serverUrl => _serverUrl;
  ConnectionMode get connectionMode => _connectionMode;
  bool get isLive => _connectionMode == ConnectionMode.liveBackend;

  /// Enterprise Hub unreachable: writes pause until it reconnects (fail closed).
  bool get enterpriseFailClosed => isEnterprise && _enterpriseFailClosed;

  /// Enterprise spaces only use Hub models: every model setting is hidden.
  bool get modelSettingsVisible => !isEnterprise;

  void signIn({required AppUser user, required String serverUrl, ConnectionMode mode = ConnectionMode.liveBackend}) {
    _user = user;
    _serverUrl = serverUrl;
    _connectionMode = mode;
    notifyListeners();
  }

  EnterpriseBrandingProfile? _enterpriseBranding;
  Uint8List? _brandAppIconBytes;

  EnterpriseBrandingProfile? get enterpriseBranding =>
      isEnterprise && (_enterpriseBranding?.enabled ?? false) ? _enterpriseBranding : null;

  Uint8List? get brandAppIconBytes => isEnterprise ? _brandAppIconBytes : null;

  Color? get activeBrandingCustomAccent => enterpriseBranding?.parseCustomAccentColor();

  String get effectiveBrandName {
    final b = enterpriseBranding;
    if (b != null && b.brandName.isNotEmpty) return b.brandName;
    if (isEnterprise) {
      final ent = activeSpace?.enterpriseName?.trim();
      if (ent != null && ent.isNotEmpty) return ent;
    }
    return 'BotSeat';
  }

  /// Applies enterprise branding exclusively for Enterprise Spaces as a non-destructive
  /// overlay (never mutates personal `_themePreference` or `_accent`) and updates native
  /// runtime task appearance when enabled (Spec 018).
  void applyEnterpriseBranding(EnterpriseBrandingProfile? profile, {String? serverUrl}) {
    if (!isEnterprise || profile == null || !profile.enabled) {
      clearEnterpriseBranding();
      return;
    }
    _enterpriseBranding = profile;
    notifyListeners();

    final baseUrl = (serverUrl ?? _serverUrl).trim();
    final iconUrl = profile.resolveAssetUrl(baseUrl, 'appIconLight', fallbackSlot: 'appIconDark');
    unawaited(_syncBrandIconAndTaskChrome(profile, iconUrl));
  }

  Future<void> _syncBrandIconAndTaskChrome(
    EnterpriseBrandingProfile profile,
    String? iconUrl,
  ) async {
    Uint8List? iconBytes;
    if (iconUrl != null) {
      iconBytes = await EnterpriseBrandingAssetLoader.fetch(iconUrl);
    }
    if (_enterpriseBranding?.revision != profile.revision || !isEnterprise) return;
    if (iconBytes != null) {
      _brandAppIconBytes = iconBytes;
      notifyListeners();
    }
    if (profile.enableRuntimeAppIcon) {
      final label = profile.shortName.isNotEmpty
          ? profile.shortName
          : (profile.brandName.isNotEmpty ? profile.brandName : effectiveBrandName);
      unawaited(PlatformBrandIconChannel.updateTaskAppearance(label: label, iconBytes: iconBytes));
    }
  }

  void clearEnterpriseBranding({bool notify = true}) {
    final hadBranding = _enterpriseBranding != null || _brandAppIconBytes != null;
    _enterpriseBranding = null;
    _brandAppIconBytes = null;
    if (hadBranding) {
      unawaited(PlatformBrandIconChannel.resetTaskAppearance());
      if (notify) notifyListeners();
    }
  }

  void signOut() {
    _user = null;
    clearEnterpriseBranding(notify: false);
    resetParallelTasksAndSideChats(notify: false);
    notifyListeners();
  }

  /// Applies profile edits (display name / avatar) to the signed-in user.
  void updateUserProfile({
    String? displayName,
    String? email,
    String? avatarUrl,
    bool clearAvatarUrl = false,
    String? addressName,
    bool clearAddressName = false,
  }) {
    final current = _user;
    if (current == null) return;
    _user = current.copyWith(
      displayName: displayName,
      email: email,
      avatarUrl: avatarUrl,
      clearAvatarUrl: clearAvatarUrl,
      addressName: addressName,
      clearAddressName: clearAddressName,
    );
    notifyListeners();
  }

  void switchSpace(String spaceId) {
    final target = _spaces.where((s) => s.id == spaceId).firstOrNull;
    if (target == null || target.id == _activeSpaceId) return;
    _activeSpaceId = target.id;
    _serverUrl = target.serverUrl;
    _enterpriseFailClosed = false;
    // Always clear previous enterprise branding on any space change (prevents personal & cross-enterprise leaks)
    clearEnterpriseBranding(notify: false);
    resetParallelTasksAndSideChats(notify: false);
    notifyListeners();
  }

  void addSpace(SavedSpace space, {bool activate = true}) {
    _spaces = <SavedSpace>[..._spaces.where((s) => s.id != space.id), space];
    if (activate) {
      _activeSpaceId = space.id;
      _serverUrl = space.serverUrl;
    }
    notifyListeners();
  }

  void removeSpace(String spaceId) {
    _spaces = _spaces.where((s) => s.id != spaceId).toList();
    if (_activeSpaceId == spaceId) {
      _activeSpaceId = _spaces.isEmpty ? null : _spaces.first.id;
      _serverUrl = activeSpace?.serverUrl ?? '';
    }
    notifyListeners();
  }

  void setEnterpriseFailClosed(bool value) => _set(() => _enterpriseFailClosed = value, _enterpriseFailClosed != value);

  void setConnectionMode(ConnectionMode mode) => _set(() => _connectionMode = mode, _connectionMode != mode);

  // ---------------------------------------------------------------------------
  // Domain data
  // ---------------------------------------------------------------------------

  late List<BotProfile> _bots;
  late List<ConversationSummary> _conversations;
  late List<ChatMessage> _messages;
  late List<NeedsMeItem> _needsMe;
  late List<NeedsMeItem> _todos;
  late List<OutcomeSummary> _outcomes;
  late OutcomeStats _outcomeStats;
  late List<CalendarEvent> _events;
  late List<LibraryEntry> _library;
  late List<PluginItem> _plugins;
  late List<OnlineMarketplaceApp> _communityPlugins;
  late List<OnlineMarketplaceApp> _onlineMarketApps;
  late List<PluginSourceSummary> _pluginSources;
  late List<RoutineItem> _routines;
  late List<BotMemory> _memories;
  late List<ActiveTask> _tasks;
  late Map<String, List<ActivityRunRecord>> _runLogs;
  late Map<String, ActivityRunDetail> _runDetails;
  final Map<String, List<BotTaskSummary>> _parallelTasksByBot = <String, List<BotTaskSummary>>{};
  final Map<String, BotTaskDetail> _parallelTaskDetails = <String, BotTaskDetail>{};
  final Map<String, List<SideChatSummary>> _sideChatsByBot = <String, List<SideChatSummary>>{};
  final Map<String, String> _activeSideChatByBot = <String, String>{};
  bool _tasksUnsupported = false;
  bool _sideChatsUnsupported = false;
  late List<CloudComputerInfo> _computers;
  late List<ModelProviderSummary> _providers;
  late TokenUsageSummary _tokenUsage;
  late AppSettingsValues _settings;
  List<SidebarSectionSpec> _sidebarSections = const <SidebarSectionSpec>[];
  Map<String, String> _sectionByChannel = const <String, String>{};
  List<String>? _serverPinnedIds;
  final Map<String, Uint8List> _avatarCache = <String, Uint8List>{};
  int _avatarCacheVersion = 0;
  final Map<String, Uint8List> _assetCache = <String, Uint8List>{};
  static const int _kMaxAssetCacheEntries = 96;

  List<BotProfile> get bots => List<BotProfile>.unmodifiable(_bots);
  List<SidebarSectionSpec> get sidebarSections => List<SidebarSectionSpec>.unmodifiable(_sidebarSections);
  Map<String, String> get sectionByChannel => Map<String, String>.unmodifiable(_sectionByChannel);
  bool get hasServerSidebarLayout =>
      _serverPinnedIds != null || _sidebarSections.isNotEmpty || _sectionByChannel.isNotEmpty;

  int get avatarCacheVersion => _avatarCacheVersion;

  Uint8List? avatarBytesFor(String? url) => (url == null || url.isEmpty) ? null : _avatarCache[url];

  void putAvatarBytes(String url, Uint8List bytes) {
    if (url.isEmpty || bytes.isEmpty) return;
    _avatarCache[url] = bytes;
    _avatarCacheVersion++;
    notifyListeners();
  }

  Uint8List? assetBytesFor(String? key) => (key == null || key.isEmpty) ? null : _assetCache[key];

  void putAssetBytes(String key, Uint8List bytes) {
    if (key.isEmpty || bytes.isEmpty) return;
    _assetCache.remove(key);
    _assetCache[key] = bytes;
    while (_assetCache.length > _kMaxAssetCacheEntries) {
      _assetCache.remove(_assetCache.keys.first);
    }
    notifyListeners();
  }

  List<BotProfile> get pinnedBots {
    final serverPins = _serverPinnedIds;
    if (serverPins != null) {
      final result = <BotProfile>[];
      final seen = <String>{};
      for (final pinId in serverPins) {
        final match = _bots.where((b) => b.id == pinId || b.dmChannelId == pinId).firstOrNull;
        if (match != null && seen.add(match.id)) {
          result.add(match);
        }
      }
      return result;
    }
    return _bots.where((b) => b.pinned).toList(growable: false);
  }

  List<ConversationSummary> get conversations => List<ConversationSummary>.unmodifiable(_conversations);
  List<ConversationSummary> conversationsIn(ConversationSection section) =>
      _conversations.where((c) => c.section == section).toList(growable: false);
  List<NeedsMeItem> get needsMe => List<NeedsMeItem>.unmodifiable(_needsMe);
  List<NeedsMeItem> get todos => List<NeedsMeItem>.unmodifiable(_todos);
  List<OutcomeSummary> get outcomes => List<OutcomeSummary>.unmodifiable(_outcomes);
  OutcomeStats get outcomeStats => _outcomeStats;
  List<CalendarEvent> get events => List<CalendarEvent>.unmodifiable(_events);
  List<LibraryEntry> get library => List<LibraryEntry>.unmodifiable(_library);
  List<PluginItem> get plugins => List<PluginItem>.unmodifiable(_plugins);
  List<OnlineMarketplaceApp> get communityPlugins => List<OnlineMarketplaceApp>.unmodifiable(_communityPlugins);
  List<OnlineMarketplaceApp> get onlineMarketApps => List<OnlineMarketplaceApp>.unmodifiable(_onlineMarketApps);
  List<PluginSourceSummary> get pluginSources => List<PluginSourceSummary>.unmodifiable(_pluginSources);
  List<RoutineItem> get routines => List<RoutineItem>.unmodifiable(_routines);
  List<BotMemory> get memories => List<BotMemory>.unmodifiable(_memories);
  List<ActiveTask> get tasks => List<ActiveTask>.unmodifiable(_tasks);
  List<CloudComputerInfo> get computers => List<CloudComputerInfo>.unmodifiable(_computers);
  List<ModelProviderSummary> get providers => List<ModelProviderSummary>.unmodifiable(_providers);
  TokenUsageSummary get tokenUsage => _tokenUsage;
  AppSettingsValues get settings => _settings;

  int get needsMeCount => _needsMe.length;
  int get activeWorkingBotsCount => _bots.where((b) => b.working).length;
  int get overdueCount => _events.where((e) => e.overdue).length;
  int get installedPluginCount => _plugins.where((p) => p.state != PluginConnectionState.notInstalled).length;

  BotProfile? botById(String id) => _bots.where((b) => b.id == id).firstOrNull;
  ConversationSummary? conversationById(String id) => _conversations.where((c) => c.id == id).firstOrNull;

  /// Primary 1:1 conversation of a bot.
  ConversationSummary? conversationForBot(String botId) {
    final dmId = botById(botId)?.dmChannelId;
    if (dmId != null && dmId.isNotEmpty) {
      final exact = conversationById(dmId);
      if (exact != null) return exact;
    }
    return _conversations.where((c) => !c.isGroup && c.botIds.contains(botId)).firstOrNull;
  }

  List<ChatMessage> messagesFor(String conversationId) =>
      _messages.where((m) => m.conversationId == conversationId).toList(growable: false);
  List<RoutineItem> routinesFor(String botId) => _routines.where((r) => r.botId == botId).toList(growable: false);
  List<BotMemory> memoriesFor(String botId) => _memories.where((m) => m.botId == botId).toList(growable: false);
  List<ActiveTask> tasksFor(String botId) => _tasks.where((t) => t.botId == botId).toList(growable: false);
  List<ActivityRunRecord> runLogsFor(String botId) =>
      List<ActivityRunRecord>.unmodifiable(_runLogs[botId] ?? const <ActivityRunRecord>[]);
  ActivityRunDetail? runDetailFor(String taskId) => _runDetails[taskId];

  // ---- Parallel tasks & temporary sessions (Spec 023) ----

  bool get tasksUnsupported => _tasksUnsupported;
  bool get sideChatsUnsupported => _sideChatsUnsupported;

  List<BotTaskSummary> parallelTasksFor(String botId) =>
      List<BotTaskSummary>.unmodifiable(_parallelTasksByBot[botId] ?? const <BotTaskSummary>[]);

  List<BotTaskSummary> parallelTasksForChannel(String botId, String channelId) =>
      (_parallelTasksByBot[botId] ?? const <BotTaskSummary>[])
          .where((t) => t.originChannelId == channelId)
          .toList(growable: false);

  BotTaskDetail? parallelTaskDetailFor(String taskId) => _parallelTaskDetails[taskId];

  List<SideChatSummary> sideChatsFor(String botId) =>
      List<SideChatSummary>.unmodifiable(_sideChatsByBot[botId] ?? const <SideChatSummary>[]);

  SideChatSummary? sideChatByChannelId(String channelId) {
    for (final list in _sideChatsByBot.values) {
      for (final sc in list) {
        if (sc.channelId == channelId) return sc;
      }
    }
    return null;
  }

  String? activeSideChatIdFor(String botId) => _activeSideChatByBot[botId];

  void setTasksUnsupported(bool value) => _set(() => _tasksUnsupported = value, _tasksUnsupported != value);

  void setSideChatsUnsupported(bool value) => _set(() => _sideChatsUnsupported = value, _sideChatsUnsupported != value);

  void setActiveSideChat(String botId, String? channelId) {
    if (channelId == null || channelId.isEmpty) {
      if (_activeSideChatByBot.remove(botId) != null) notifyListeners();
    } else if (_activeSideChatByBot[botId] != channelId) {
      _activeSideChatByBot[botId] = channelId;
      notifyListeners();
    }
  }

  void applyBotParallelTasks(String botId, List<BotTaskSummary> tasks) {
    _parallelTasksByBot[botId] = List<BotTaskSummary>.of(tasks);
    notifyListeners();
  }

  void upsertBotParallelTask(BotTaskSummary task) {
    final list = List<BotTaskSummary>.of(_parallelTasksByBot[task.botId] ?? const <BotTaskSummary>[]);
    final idx = list.indexWhere((t) => t.id == task.id);
    if (idx >= 0) {
      list[idx] = task;
    } else {
      list.insert(0, task);
    }
    _parallelTasksByBot[task.botId] = list;
    final existingDetail = _parallelTaskDetails[task.id];
    if (existingDetail != null) {
      _parallelTaskDetails[task.id] = existingDetail.copyWith(summary: task);
    }
    notifyListeners();
  }

  void removeBotParallelTask(String botId, String taskId) {
    final list = _parallelTasksByBot[botId];
    if (list != null) {
      _parallelTasksByBot[botId] = list.where((t) => t.id != taskId).toList();
    }
    _parallelTaskDetails.remove(taskId);
    notifyListeners();
  }

  void applyBotParallelTaskDetail(BotTaskDetail detail) {
    _parallelTaskDetails[detail.id] = detail;
    final list = List<BotTaskSummary>.of(_parallelTasksByBot[detail.botId] ?? const <BotTaskSummary>[]);
    final idx = list.indexWhere((t) => t.id == detail.id);
    if (idx >= 0) {
      list[idx] = detail.summary;
    } else {
      list.insert(0, detail.summary);
    }
    _parallelTasksByBot[detail.botId] = list;
    notifyListeners();
  }

  void applyBotSideChats(String botId, List<SideChatSummary> sideChats) {
    _sideChatsByBot[botId] = List<SideChatSummary>.of(sideChats);
    final activeId = _activeSideChatByBot[botId];
    if (activeId != null && !sideChats.any((sc) => sc.channelId == activeId)) {
      _activeSideChatByBot.remove(botId);
    }
    notifyListeners();
  }

  void upsertBotSideChat(SideChatSummary sideChat) {
    final list = List<SideChatSummary>.of(_sideChatsByBot[sideChat.botId] ?? const <SideChatSummary>[]);
    final idx = list.indexWhere((sc) => sc.channelId == sideChat.channelId);
    if (idx >= 0) {
      list[idx] = sideChat;
    } else {
      list.insert(0, sideChat);
    }
    _sideChatsByBot[sideChat.botId] = list;
    notifyListeners();
  }

  void removeBotSideChat(String botId, String channelId) {
    final list = _sideChatsByBot[botId];
    if (list != null) {
      _sideChatsByBot[botId] = list.where((sc) => sc.channelId != channelId).toList();
    } else {
      for (final entry in _sideChatsByBot.entries.toList()) {
        final next = entry.value.where((sc) => sc.channelId != channelId).toList();
        if (next.length != entry.value.length) {
          _sideChatsByBot[entry.key] = next;
        }
      }
    }
    if (_activeSideChatByBot[botId] == channelId) {
      _activeSideChatByBot.remove(botId);
    }
    _activeSideChatByBot.removeWhere((_, cid) => cid == channelId);
    _messages = _messages.where((m) => m.conversationId != channelId).toList();
    notifyListeners();
  }

  void markSideChatRead(String channelId) {
    var changed = false;
    for (final entry in _sideChatsByBot.entries) {
      final idx = entry.value.indexWhere((sc) => sc.channelId == channelId);
      if (idx >= 0 && entry.value[idx].unreadCount != 0) {
        final next = List<SideChatSummary>.of(entry.value);
        next[idx] = next[idx].copyWith(unreadCount: 0);
        _sideChatsByBot[entry.key] = next;
        changed = true;
      }
    }
    if (changed) notifyListeners();
  }

  void resetParallelTasksAndSideChats({bool notify = true}) {
    _parallelTasksByBot.clear();
    _parallelTaskDetails.clear();
    _sideChatsByBot.clear();
    _activeSideChatByBot.clear();
    _tasksUnsupported = false;
    _sideChatsUnsupported = false;
    if (notify) notifyListeners();
  }
  List<LibraryEntry> libraryFor(String botId) => _library.where((e) => e.botId == botId).toList(growable: false);
  List<CalendarEvent> eventsOn(DateTime day) => _events
      .where((e) => e.date.year == day.year && e.date.month == day.month && e.date.day == day.day)
      .toList(growable: false);

  // ---- mutations (optimistic, local) ----

  void markConversationRead(String id) => _replaceConversation(id, (c) => c.copyWith(unread: 0));
  void toggleConversationMute(String id) => _replaceConversation(id, (c) => c.copyWith(muted: !c.muted));
  void setConversationMuted(String id, bool muted) => _replaceConversation(id, (c) => c.copyWith(muted: muted));

  void updateConversationActivity(
    String id, {
    LocalizedText? lastMessage,
    LocalizedText? timeLabel,
  }) {
    if (lastMessage == null && timeLabel == null) return;
    _replaceConversation(
      id,
      (c) => c.copyWith(
        lastMessage: lastMessage ?? c.lastMessage,
        timeLabel: timeLabel ?? c.timeLabel,
      ),
    );
  }

  void applyChannelUnreadCounts(Map<String, int> unreadByChannel) {
    var changed = false;
    final next = <ConversationSummary>[
      for (final c in _conversations)
        () {
          final count = unreadByChannel[c.id] ?? 0;
          if (c.unread == count) return c;
          changed = true;
          return c.copyWith(unread: count);
        }(),
    ];
    if (changed) {
      _conversations = next;
      notifyListeners();
    }
  }

  void toggleBotPin(String botId) {
    final target = botById(botId);
    final nextPinned = !(target?.pinned ?? false);
    _bots = <BotProfile>[for (final b in _bots) b.id == botId ? b.copyWith(pinned: nextPinned) : b];
    final serverPins = _serverPinnedIds;
    if (serverPins != null && target != null) {
      final idsToMatch = <String>{botId, if (target.dmChannelId != null) target.dmChannelId!};
      if (nextPinned) {
        if (!serverPins.any(idsToMatch.contains)) {
          _serverPinnedIds = <String>[target.dmChannelId ?? botId, ...serverPins];
        }
      } else {
        _serverPinnedIds = serverPins.where((id) => !idsToMatch.contains(id)).toList();
      }
    }
    notifyListeners();
  }

  void updateBot(BotProfile bot) {
    _bots = <BotProfile>[for (final b in _bots) b.id == bot.id ? bot : b];
    notifyListeners();
  }

  void removeBot(String botId) {
    _bots = _bots.where((b) => b.id != botId).toList();
    _conversations = _conversations.where((c) => c.isGroup || !c.botIds.contains(botId)).toList();
    _runLogs.remove(botId);
    _parallelTasksByBot.remove(botId);
    _parallelTaskDetails.removeWhere((_, detail) => detail.botId == botId);
    _sideChatsByBot.remove(botId);
    _activeSideChatByBot.remove(botId);
    notifyListeners();
  }

  void sendMessage(
    String conversationId,
    String text, {
    List<Map<String, Object?>> attachments = const <Map<String, Object?>>[],
    Map<String, Object?>? replyTo,
  }) {
    final trimmed = text.trim();
    if (trimmed.isEmpty && attachments.isEmpty) return;
    final data = <String, Object?>{
      if (attachments.isNotEmpty) 'attachments': attachments,
      if (replyTo != null) 'replyTo': replyTo,
      'createdAt': DateTime.now().toUtc().toIso8601String(),
    };
    final preview =
        trimmed.isNotEmpty ? trimmed : attachments.map((a) => (a['name'] ?? 'Attachment').toString()).join(', ');
    _messages = <ChatMessage>[
      ..._messages,
      ChatMessage(
        id: 'local-${DateTime.now().microsecondsSinceEpoch}',
        conversationId: conversationId,
        role: ChatRole.user,
        kind: ChatBlockKind.text,
        text: LocalizedText.same(trimmed),
        data: data,
      ),
    ];
    final now = DateTime.now();
    final nowLabel = LocalizedText.same(
      '${now.hour.toString().padLeft(2, '0')}:${now.minute.toString().padLeft(2, '0')}',
    );
    _replaceConversation(
      conversationId,
      (c) => c.copyWith(lastMessage: LocalizedText.same(preview), timeLabel: nowLabel),
      notify: false,
    );
    notifyListeners();
  }

  /// Removes a NeedsMe / todo item after approve / decide / accept / done.
  void resolveNeedsMe(String id) {
    final before = _needsMe.length + _todos.length;
    _needsMe = _needsMe.where((n) => n.id != id).toList();
    _todos = _todos.where((n) => n.id != id).toList();
    if (_needsMe.length + _todos.length != before) {
      _outcomeStats = OutcomeStats(
        needsMe: _needsMe.length,
        inProgress: _outcomeStats.inProgress,
        dueThisWeek: _outcomeStats.dueThisWeek,
        doneThisWeek: _outcomeStats.doneThisWeek + 1,
      );
      notifyListeners();
    }
  }

  void toggleRoutine(String id) {
    _routines = <RoutineItem>[for (final r in _routines) r.id == id ? r.copyWith(enabled: !r.enabled) : r];
    notifyListeners();
  }

  void setRoutineEnabled(String id, bool enabled) {
    _routines = <RoutineItem>[for (final r in _routines) r.id == id ? r.copyWith(enabled: enabled) : r];
    notifyListeners();
  }

  void upsertRoutine(RoutineItem item) {
    final exists = _routines.any((r) => r.id == item.id);
    _routines = exists
        ? <RoutineItem>[for (final r in _routines) r.id == item.id ? item : r]
        : <RoutineItem>[..._routines, item];
    notifyListeners();
  }

  void addMemory(BotMemory memory) {
    _memories = <BotMemory>[..._memories, memory];
    notifyListeners();
  }

  void removeMemory(String id) {
    _memories = _memories.where((m) => m.id != id).toList();
    notifyListeners();
  }

  void setPluginState(String id, PluginConnectionState state, {int? accounts}) {
    _plugins = <PluginItem>[for (final p in _plugins) p.id == id ? p.copyWith(state: state, accounts: accounts) : p];
    notifyListeners();
  }

  void toggleLibraryPin(String id) {
    _library = <LibraryEntry>[for (final e in _library) e.id == id ? e.copyWith(pinned: !e.pinned) : e];
    notifyListeners();
  }

  void upsertLibraryEntry(LibraryEntry entry) {
    final exists = _library.any((e) => e.id == entry.id);
    _library = exists
        ? <LibraryEntry>[for (final e in _library) e.id == entry.id ? entry : e]
        : <LibraryEntry>[entry, ..._library];
    notifyListeners();
  }

  void updateSettings(AppSettingsValues Function(AppSettingsValues current) update) {
    _settings = update(_settings);
    notifyListeners();
  }

  // ---- live sync entry points (Rust Core FFI, Step 5) ----

  void applyBots(List<BotProfile> value) => _set(() => _bots = List<BotProfile>.of(value), true);
  void applyConversations(List<ConversationSummary> value) => _set(() {
        _conversations = <ConversationSummary>[
          for (final c in value)
            if (_sectionByChannel.isEmpty)
              c
            else
              c.copyWith(
                sectionId: _sectionByChannel[c.id] ??
                    (!c.isGroup && c.botIds.isNotEmpty ? _sectionByChannel[c.botIds.first] : null),
              ),
        ];
      }, true);
  void applyMessages(String conversationId, List<ChatMessage> value) => _set(() {
        _messages = <ChatMessage>[..._messages.where((m) => m.conversationId != conversationId), ...value];
      }, true);
  void applyNeedsMe(List<NeedsMeItem> value) => _set(() => _needsMe = List<NeedsMeItem>.of(value), true);
  void applyOutcomes(List<OutcomeSummary> value, OutcomeStats stats) => _set(() {
        _outcomes = List<OutcomeSummary>.of(value);
        _outcomeStats = stats;
      }, true);
  void applyEvents(List<CalendarEvent> value) => _set(() => _events = List<CalendarEvent>.of(value), true);
  void applyLibrary(List<LibraryEntry> value) => _set(() => _library = List<LibraryEntry>.of(value), true);
  void applyPlugins(List<PluginItem> value) => _set(() => _plugins = List<PluginItem>.of(value), true);
  void applyCommunityPlugins(List<OnlineMarketplaceApp> value) =>
      _set(() => _communityPlugins = List<OnlineMarketplaceApp>.of(value), true);
  void applyOnlineMarketApps(List<OnlineMarketplaceApp> value) =>
      _set(() => _onlineMarketApps = List<OnlineMarketplaceApp>.of(value), true);
  void applyPluginSources(List<PluginSourceSummary> value) =>
      _set(() => _pluginSources = List<PluginSourceSummary>.of(value), true);
  void addPluginSource(PluginSourceSummary source) =>
      _set(() => _pluginSources = <PluginSourceSummary>[..._pluginSources, source], true);
  void updatePluginSource(PluginSourceSummary updated) => _set(() {
        _pluginSources = <PluginSourceSummary>[
          for (final s in _pluginSources) s.id == updated.id ? updated : s,
        ];
      }, true);
  void removePluginSource(String id) =>
      _set(() => _pluginSources = _pluginSources.where((s) => s.id != id).toList(), true);
  void markCommunityPluginInstalled(String appId, {PluginItem? installedPlugin}) => _set(() {
        _communityPlugins = <OnlineMarketplaceApp>[
          for (final c in _communityPlugins) c.id == appId ? c.copyWith(installed: true) : c,
        ];
        _onlineMarketApps = <OnlineMarketplaceApp>[
          for (final c in _onlineMarketApps) c.id == appId ? c.copyWith(installed: true) : c,
        ];
        if (installedPlugin != null && !_plugins.any((p) => p.id == installedPlugin.id)) {
          _plugins = <PluginItem>[..._plugins, installedPlugin];
        }
      }, true);
  void applyRoutines(List<RoutineItem> value) => _set(() => _routines = List<RoutineItem>.of(value), true);
  void applyBotMemories(String botId, List<BotMemory> value) => _set(() {
        _memories = <BotMemory>[..._memories.where((m) => m.botId != botId), ...value];
      }, true);
  void applyTasks(List<ActiveTask> value) => _set(() => _tasks = List<ActiveTask>.of(value), true);
  void applyBotTasks(String botId, List<ActiveTask> tasks) {
    _tasks = [..._tasks.where((t) => t.botId != botId), ...tasks];
    _bots = [
      for (final bot in _bots) bot.id == botId ? bot.copyWith(working: tasks.isNotEmpty) : bot,
    ];
    notifyListeners();
  }

  void applyBotRunLogs(String botId, List<ActivityRunRecord> runs) {
    _runLogs[botId] = List<ActivityRunRecord>.of(runs);
    notifyListeners();
  }

  void applyRunDetail(String taskId, ActivityRunDetail detail) {
    _runDetails[taskId] = detail;
    notifyListeners();
  }

  void applyComputers(List<CloudComputerInfo> value) =>
      _set(() => _computers = List<CloudComputerInfo>.of(value), true);

  void applyProviders(List<ModelProviderSummary> value) =>
      _set(() => _providers = List<ModelProviderSummary>.of(value), true);
  void applyTokenUsage(TokenUsageSummary value) => _set(() => _tokenUsage = value, true);

  void applySidebarLayout({
    required List<String> pinnedIds,
    required List<SidebarSectionSpec> sections,
    required Map<String, String> sectionByChannel,
  }) {
    _serverPinnedIds = List<String>.of(pinnedIds);
    _sidebarSections = List<SidebarSectionSpec>.of(sections);
    _sectionByChannel = Map<String, String>.of(sectionByChannel);
    final pinSet = pinnedIds.toSet();
    _bots = <BotProfile>[
      for (final b in _bots)
        b.copyWith(pinned: pinSet.contains(b.id) || (b.dmChannelId != null && pinSet.contains(b.dmChannelId))),
    ];
    _conversations = <ConversationSummary>[
      for (final c in _conversations)
        c.copyWith(
          sectionId:
              sectionByChannel[c.id] ?? (!c.isGroup && c.botIds.isNotEmpty ? sectionByChannel[c.botIds.first] : null),
        ),
    ];
    notifyListeners();
  }

  // ---------------------------------------------------------------------------

  void _replaceConversation(String id, ConversationSummary Function(ConversationSummary) update, {bool notify = true}) {
    var changed = false;
    _conversations = _conversations.map((c) {
      if (c.id != id) return c;
      changed = true;
      return update(c);
    }).toList();
    if (changed && notify) notifyListeners();
  }

  void _set(VoidCallback apply, bool changed) {
    if (!changed) return;
    apply();
    notifyListeners();
  }

  @override
  void dispose() {
    localeController.removeListener(notifyListeners);
    glassQuality.removeListener(notifyListeners);
    localeController.dispose();
    glassQuality.dispose();
    appUpdates.removeListener(_onAppUpdatesChanged);
    appUpdates.dispose();
    super.dispose();
  }

  MobileEnterprisePolicySnapshot? _enterpriseEffectivePolicy;
  MobileEnterprisePolicySnapshot? get enterpriseEffectivePolicy =>
      (isEnterprise && isSignedIn) ? _enterpriseEffectivePolicy : null;

  MobileWatermarkPolicy? _enterpriseWatermarkPolicy;
  MobileWatermarkPolicy? get enterpriseWatermarkPolicy =>
      (isEnterprise && isSignedIn)
          ? (_enterpriseEffectivePolicy?.watermark ?? _enterpriseWatermarkPolicy)
          : null;

  void setEnterpriseEffectivePolicy(MobileEnterprisePolicySnapshot? policy) {
    _enterpriseEffectivePolicy = policy;
    _enterpriseWatermarkPolicy = policy?.watermark;
    notifyListeners();
  }

  void setEnterpriseWatermarkPolicy(MobileWatermarkPolicy? policy) {
    _enterpriseWatermarkPolicy = policy;
    notifyListeners();
  }
}

/// Publishes an [AppController] (and its locale) to the widget tree. Place
/// it ABOVE `WidgetsApp` / `MaterialApp`; put [AppDesignHost] in the app's
/// `builder` so theme + glass quality resolve with the platform MediaQuery.
class AppScope extends StatelessWidget {
  const AppScope({super.key, required this.controller, required this.child});

  final AppController controller;
  final Widget child;

  /// Subscribes to every controller change.
  static AppController of(BuildContext context) {
    final scope = context.dependOnInheritedWidgetOfExactType<_AppInherited>();
    assert(scope != null, 'AppScope.of() called without an AppScope ancestor');
    return scope!.notifier!;
  }

  /// Reads without subscribing (callbacks, initState).
  static AppController read(BuildContext context) {
    final scope = context.getInheritedWidgetOfExactType<_AppInherited>();
    assert(scope != null, 'AppScope.read() called without an AppScope ancestor');
    return scope!.notifier!;
  }

  static AppController? maybeOf(BuildContext context) =>
      context.dependOnInheritedWidgetOfExactType<_AppInherited>()?.notifier;

  @override
  Widget build(BuildContext context) {
    return _AppInherited(
      controller: controller,
      child: AppLocaleScope(controller: controller.localeController, child: child),
    );
  }
}

class _AppInherited extends InheritedNotifier<AppController> {
  const _AppInherited({required AppController controller, required super.child}) : super(notifier: controller);
}

/// Resolves [BotSeatTheme] (appearance + accent) and [GlassQualityScope]
/// (system accessibility + in-app switch) from the [AppController]. Use in
/// `MaterialApp.builder` / `WidgetsApp.builder` around the navigator.
class AppDesignHost extends StatefulWidget {
  const AppDesignHost({super.key, required this.child, this.controller});

  final Widget child;

  /// Defaults to `AppScope.of(context)`.
  final AppController? controller;

  @override
  State<AppDesignHost> createState() => _AppDesignHostState();
}

class _AppDesignHostState extends State<AppDesignHost> {
  @override
  void initState() {
    super.initState();
    Haptics.instance.attach();
  }

  @override
  Widget build(BuildContext context) {
    final controller = widget.controller ?? AppScope.of(context);
    return ListenableBuilder(
      listenable: controller,
      builder: (context, _) {
        final platform = MediaQuery.maybePlatformBrightnessOf(context) ??
            View.maybeOf(context)?.platformDispatcher.platformBrightness ??
            Brightness.light;
        final resolvedBrightness = controller.resolveBrightness(platform);
        SystemChrome.setSystemUIOverlayStyle(
          resolvedBrightness == Brightness.dark ? SystemUiOverlayStyle.light : SystemUiOverlayStyle.dark,
        );
        final theme = BotSeatThemeData(
          brightness: resolvedBrightness,
          accentColor: controller.effectiveAccent,
          customAccentColor: controller.activeBrandingCustomAccent,
          displayMode: controller.displayMode,
        );
        final branding = controller.enterpriseBranding;
        final watermarkText = (branding != null && branding.watermarkEnabled)
            ? branding.formatWatermarkText(
                displayName: controller.user?.displayName,
                email: controller.user?.username,
                enterpriseName: controller.activeSpace?.enterpriseName,
              )
            : '';
        final Widget content = watermarkText.isNotEmpty
            ? Stack(
                fit: StackFit.expand,
                children: <Widget>[
                  widget.child,
                  BrandingWatermarkOverlay(
                    text: watermarkText,
                    opacity: branding!.watermarkOpacity,
                    angleDegrees: branding.watermarkAngle,
                  ),
                ],
              )
            : widget.child;
        return GlassQualityScope(
          controller: controller.glassQuality,
          child: ResponsiveScope(
            child: BotAvatarImageScope(
              version: controller.avatarCacheVersion,
              resolve: controller.avatarBytesFor,
              child: BotSeatTheme(
                data: theme,
                child: ColoredBox(color: theme.palette.background, child: content),
              ),
            ),
          ),
        );
      },
    );
  }
}
