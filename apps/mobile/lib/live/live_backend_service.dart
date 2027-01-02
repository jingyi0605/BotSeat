import 'dart:async';
import 'dart:convert';
import 'dart:io';

import 'package:flutter/services.dart';
import 'package:flutter/widgets.dart';

import '../bridge/api.dart' as ffi;
import '../bridge/error.dart' as ffi_err;
import '../bridge/rust_loader.dart';
import '../bridge/types.dart' as ffi_types;
import '../design_system/design_system.dart';
import '../state/enterprise_policy.dart';
import '../features/auth/sign_in_screen.dart';
import '../features/chat/a2a_timeline.dart';
import '../features/chat/chat_attachments.dart';
import '../features/chat/chat_state.dart';
import '../features/outcomes/goal_model.dart';
import '../features/outcomes/outcomes_store.dart';
import '../features/outbox/outbox_store.dart' as ui_outbox;
import '../l10n/app_strings.dart';
import '../state/app_state.dart';
import 'bot_activity.dart';
import 'device_appearance.dart';
import 'live_computer_service.dart';
import 'live_outcomes_service.dart';
import 'live_plugins_service.dart';
import 'live_push_and_share_service.dart';
import 'native_calendar_sync_service.dart';

/// Bridges the Flutter Liquid Glass UI ([AppController]) to the real BotSeat
/// backend via `crates/botseat-mobile-ffi` (Rust Core encrypted storage,
/// enterprise guards, SSE/Long-Poll sync, authenticated binary fetches, and
/// durable UUIDv7 outbox).
class LiveBackendService extends ChangeNotifier {
  LiveBackendService({required this.controller});

  static final Expando<LiveBackendService> _attached = Expando<LiveBackendService>('LiveBackendService');

  static void attach(AppController controller, LiveBackendService service) {
    _attached[controller] = service;
  }

  static String? _nonEmptyString(Object? value) {
    final s = value?.toString().trim() ?? '';
    return s.isEmpty ? null : s;
  }

  static LiveBackendService? maybeOf(AppController controller) => _attached[controller];

  final AppController controller;
  late final LiveOutcomeGateway outcomes = LiveOutcomeGateway(
    controller: controller,
    request: apiRequest,
    onRefreshWorkspace: refreshOutcomes,
  );
  late final LivePluginsGateway plugins = LivePluginsGateway(controller: controller);
  late final LivePushAndShareGateway pushAndShare = LivePushAndShareGateway(
    controller: controller,
    nativeCredentialsProvider: rustCoreNativeCredentials,
  );
  late final LiveComputerGateway computer = LiveComputerGateway(controller: controller);
  late final NativeCalendarSyncService nativeCalendarSync = NativeCalendarSyncService(
    controller: controller,
    createSyncAccount: ({required String label, required bool writable, required List<String> kinds}) =>
        createCalendarSyncAccount(label: label, writable: writable, kinds: kinds),
    patchSyncAccount: (String accountId, {List<String>? kinds}) =>
        patchCalendarSyncAccount(accountId, kinds: kinds),
    deleteSyncAccount: deleteCalendarSyncAccount,
    listSyncAccounts: listCalendarSyncAccounts,
    onDidPushChanges: refreshSchedule,
  );
  String _installationId = 'mobile-device-default';

  bool _coreReady = false;
  ffi_types.SyncState _syncState = ffi_types.SyncState.hydratingCache;
  String? _lastError;
  String? _activeChannelId;
  final Map<String, ({String? enterpriseId, String? enterpriseName})> _probedEnterpriseMeta =
      <String, ({String? enterpriseId, String? enterpriseName})>{};
  final Set<String> _avatarInFlight = <String>{};
  final _assetInFlight = <String, Future<Uint8List?>>{};
  final Set<String> _assetFailed = <String>{};

  StreamSubscription<ffi_types.ProjectionDelta>? _projSub;
  StreamSubscription<ffi_types.SpacePolicySnapshot>? _policySub;
  Timer? _refreshDebounce;
  bool _fullRefreshPending = false;
  bool _activityRefreshPending = false;
  bool _scheduleRefreshPending = false;
  final _activityWatchers = <String, int>{};
  final _activityRequests = <String, Object>{};

  bool get coreReady => _coreReady;
  ffi_types.SyncState get syncState => _syncState;
  String? get lastError => _lastError;

  /// Ensures `botseat_mobile_ffi` is initialized via hardware Keychain/Keystore.
  Future<ffi_types.MobileHandshake> ensureCoreReady() async {
    final hs = await BotSeatRustLoader.bootstrapCore();
    _coreReady = true;
    final mid = hs.machineId;
    if (mid != null && mid.isNotEmpty) {
      _installationId = mid;
    }
    notifyListeners();
    return hs;
  }

  /// Capability header advertised on HTTP requests (`Spec 023`).
  static const String kCapabilitiesHeaderName = 'x-botseat-capabilities';

  /// Capability token enabling panel-mode parallel task delivery and side chat events.
  static const String kParallelTasksCapability = 'parallelTasksV1';

  /// Default capability headers for Spec 023 requests.
  static const Map<String, String> kDefaultCapabilityHeaders = <String, String>{
    kCapabilitiesHeaderName: kParallelTasksCapability,
  };

  /// Appends `?capabilities=parallelTasksV1` (or merges into existing query) for
  /// `/api/v0/events` and `/api/v0/events/poll`.
  static String eventsPathWithCapabilities(String path) {
    final uri = Uri.parse(path);
    final existing = uri.queryParameters['capabilities']?.trim() ?? '';
    final caps = existing.isEmpty
        ? kParallelTasksCapability
        : existing.split(',').map((s) => s.trim()).contains(kParallelTasksCapability)
            ? existing
            : '$existing,$kParallelTasksCapability';
    return uri.replace(queryParameters: <String, String>{
      ...uri.queryParameters,
      'capabilities': caps,
    }).toString();
  }

  /// Capability headers declared by this client.
  Map<String, String> get capabilityHeaders => kDefaultCapabilityHeaders;

  /// Authenticated API request wrapper (overridable in unit tests).
  @visibleForTesting
  Future<String> apiRequest({
    required String method,
    required String apiPath,
    String? bodyJson,
  }) =>
      ffi.apiRequest(method: method, apiPath: apiPath, bodyJson: bodyJson);

  int _clientIdSeq = 0;

  String _nextClientId(String prefix) =>
      '$prefix-${DateTime.now().microsecondsSinceEpoch}-${_clientIdSeq++}';

  static const Set<String> _domain404Codes = <String>{
    'bot_not_found',
    'task_not_found',
    'side_chat_not_found',
    'channel_not_found',
  };

  bool _isHttp404(Object err) {
    if (err is ffi_err.MobileError) {
      return err.httpStatus == 404;
    }
    final msg = err.toString();
    return msg.contains('404');
  }

  bool _isCollectionRouteUnsupported404(Object err) {
    if (!_isHttp404(err)) return false;
    if (err is ffi_err.MobileError) {
      return !_domain404Codes.contains(err.code);
    }
    final msg = err.toString();
    return !_domain404Codes.any((code) => msg.contains(code));
  }

  late final DeviceAppearance appearance = DeviceAppearance(controller);
  int _preferencesWriteGeneration = 0;
  int _notificationGeneration = 0;
  int _zoneGeneration = 0;
  int _routinesGeneration = 0;
  int _unreadGeneration = 0;
  bool _unreadSyncInFlight = false;
  bool _unreadSyncQueued = false;
  Map<String, ({int count, String? throughSequence, String? throughNotificationSequence})> _unreadByChannel =
      <String, ({int count, String? throughSequence, String? throughNotificationSequence})>{};
  Map<String, dynamic> _confirmedPreferences = <String, dynamic>{};
  Future<void> _preferenceWrites = Future<void>.value();

  void _resetPreferences() {
    _preferencesWriteGeneration++;
    _notificationGeneration++;
    _zoneGeneration++;
    _routinesGeneration++;
    _unreadGeneration++;
    _unreadSyncInFlight = false;
    _unreadSyncQueued = false;
    _unreadByChannel = <String, ({int count, String? throughSequence, String? throughNotificationSequence})>{};
    _confirmedPreferences = <String, dynamic>{};
    controller.resetAccountPreferences();
    controller.resetParallelTasksAndSideChats();
    controller.applyRoutines(const <RoutineItem>[]);
    appearance.reset();
  }

  Future<void> refreshPreferences() async {
    if (!controller.isLive || !controller.isSignedIn) return;
    await Future.wait([_syncPreferences(), _syncNotificationPreferences(), _syncTimeZone(), syncChannelUnread()]);
  }

  Future<void> _syncPreferences() async {
    final scope = controller.activeSpace?.id;
    // Read write generation without bumping it so concurrent reads (e.g. SSE
    // echo of our own PATCH) never drop an in-flight savePreferences response.
    final generation = _preferencesWriteGeneration;
    await _preferenceWrites;
    if (generation != _preferencesWriteGeneration || scope != controller.activeSpace?.id || !controller.isSignedIn) {
      return;
    }
    Map<String, dynamic>? prefs;
    try {
      final raw = await apiRequest(method: 'GET', apiPath: '/api/v0/user-preferences');
      final decoded = jsonDecode(raw);
      if (decoded is Map<String, dynamic>) {
        prefs = Map<String, dynamic>.of(decoded);
      }
    } catch (_) {
      // Fall back to /api/v0/feature-settings below (mirrors desktop GeneralSection).
    }
    if (prefs == null || !prefs.containsKey('streamBotReplies')) {
      try {
        final featRaw = await apiRequest(method: 'GET', apiPath: '/api/v0/feature-settings');
        final featDecoded = jsonDecode(featRaw);
        if (featDecoded is Map<String, dynamic> && featDecoded.containsKey('streamBotReplies')) {
          prefs ??= <String, dynamic>{};
          prefs['streamBotReplies'] = featDecoded['streamBotReplies'];
        }
      } catch (_) {
        // Keep the last confirmed values when temporarily disconnected.
      }
    }
    if (prefs != null &&
        generation == _preferencesWriteGeneration &&
        scope == controller.activeSpace?.id &&
        controller.isSignedIn) {
      _confirmedPreferences = <String, dynamic>{..._confirmedPreferences, ...prefs};
      controller.applyAccountPreferences(prefs);
    }
  }

  Future<Map<String, dynamic>> _patchPreferencesOnServer(Map<String, Object> patch) async {
    try {
      final raw = await apiRequest(
        method: 'PATCH',
        apiPath: '/api/v0/user-preferences',
        bodyJson: jsonEncode(patch),
      );
      final decoded = jsonDecode(raw);
      if (decoded is Map<String, dynamic>) {
        return decoded;
      }
      throw const FormatException('Invalid user-preferences response');
    } catch (err) {
      // Mirror desktop GeneralSection: if /api/v0/user-preferences is unavailable on
      // an older server when toggling streamBotReplies, fall back to /api/v0/feature-settings.
      if (patch.length == 1 && patch.containsKey('streamBotReplies') && _shouldFallbackToFeatureSettings(err)) {
        final featRaw = await apiRequest(
          method: 'PATCH',
          apiPath: '/api/v0/feature-settings',
          bodyJson: jsonEncode(<String, Object>{'streamBotReplies': patch['streamBotReplies']!}),
        );
        final featDecoded = jsonDecode(featRaw);
        if (featDecoded is Map<String, dynamic> && featDecoded.containsKey('streamBotReplies')) {
          return <String, dynamic>{'streamBotReplies': featDecoded['streamBotReplies']};
        }
      }
      rethrow;
    }
  }

  bool _shouldFallbackToFeatureSettings(Object err) {
    if (err is ffi_err.MobileError) {
      final status = err.httpStatus;
      return status == 404 || status == 405 || status == 501;
    }
    final msg = err.toString();
    return msg.contains('404') || msg.contains('405') || msg.contains('501');
  }

  Future<void> savePreferences(Map<String, Object> patch) {
    final scope = controller.activeSpace?.id;
    if (scope == null || !controller.isSignedIn) return Future<void>.value();
    final generation = ++_preferencesWriteGeneration;
    final baseline = <String, dynamic>{
      'accent': _confirmedPreferences.containsKey('accent') ? _confirmedPreferences['accent'] : controller.accent.name,
      'spaceName': _confirmedPreferences.containsKey('spaceName')
          ? _confirmedPreferences['spaceName']
          : controller.personalSpaceName,
      'streamBotReplies': _confirmedPreferences.containsKey('streamBotReplies')
          ? _confirmedPreferences['streamBotReplies']
          : controller.settings.streamReplies,
    };
    controller.applyAccountPreferences(Map<String, dynamic>.of(patch));

    final task = _preferenceWrites.then((_) async {
      if (scope != controller.activeSpace?.id || !controller.isSignedIn) return;
      try {
        final confirmed = await _patchPreferencesOnServer(patch);
        if (scope != controller.activeSpace?.id || !controller.isSignedIn) return;
        _confirmedPreferences = <String, dynamic>{..._confirmedPreferences, ...confirmed};
        if (generation == _preferencesWriteGeneration) {
          controller.applyAccountPreferences(confirmed);
        }
      } catch (_) {
        if (generation == _preferencesWriteGeneration && scope == controller.activeSpace?.id && controller.isSignedIn) {
          final revert = <String, dynamic>{
            for (final key in patch.keys)
              if (_confirmedPreferences.containsKey(key))
                key: _confirmedPreferences[key]
              else if (baseline.containsKey(key))
                key: baseline[key],
          };
          if (revert.isNotEmpty) {
            controller.applyAccountPreferences(revert);
          }
        }
        rethrow;
      }
    });
    _preferenceWrites = task.catchError((Object _) {});
    return task;
  }

  Future<void> saveSetting(Future<void> Function() action) async {
    final scope = controller.activeSpace?.id;
    controller.setPreferenceSaveFailed(false);
    try {
      await action();
    } catch (_) {
      if (scope == controller.activeSpace?.id) controller.setPreferenceSaveFailed(true);
    }
  }

  String get installationId => _installationId;

  /// Cold-start boot: initializes Rust Core and restores any saved real-server
  /// space session. Returns `true` if a signed-in session was restored, or
  /// `false` on a fresh install so `main.dart` opens `/login`.
  Future<bool> initializeAndRestore() async {
    try {
      final hs = await ensureCoreReady();
      debugPrint(
        '[LiveBackendService] Rust Core ready: v${hs.coreVersion} proto=${hs.protocolVersion} plat=${hs.platform}',
      );
      final saved = await ffi.listSavedSpaces();
      if (saved.isEmpty) {
        return false;
      }
      _syncSavedSpacesToController(saved, activePartitionKey: hs.activeSpacePartitionKey);
      final active = saved.where((s) => s.spacePartitionKey == hs.activeSpacePartitionKey).firstOrNull ?? saved.first;
      if (!active.hasToken) return false;

      controller.signIn(
        user: AppUser(
          id: active.userId,
          displayName: active.displayName ?? active.username ?? active.userId,
          username: active.username ?? active.userId,
        ),
        serverUrl: active.serverUrl,
        mode: ConnectionMode.liveBackend,
      );
      controller.switchSpace(active.spacePartitionKey);
      await _activateDraftScope(active.spacePartitionKey);
      await appearance.restore();
      if (active.spaceKind == ffi_types.MobileSpaceKind.enterprise) {
        unawaited(refreshEnterpriseBranding(active.serverUrl));
      } else {
        controller.clearEnterpriseBranding();
      }
      unawaited(_hydrateAndStream());
      unawaited(nativeCalendarSync.loadForActiveSpace(syncIfDue: true));
      return true;
    } catch (err) {
      _lastError = err.toString();
      debugPrint('[LiveBackendService] Cold-start restore skipped/failed: $err');
      notifyListeners();
      return false;
    }
  }

  Future<void> _hydrateAndStream() async {
    await syncActiveSpace();
    await startLiveStreams();
    unawaited(nativeCalendarSync.loadForActiveSpace(syncIfDue: true));
  }

  /// Fetches public enterprise branding from Hub (`/api/v0/auth/config`) and applies it
  /// to the active Enterprise Space (Spec 018). Fails silently so login/chat is never blocked.
  Future<void> refreshEnterpriseBranding(String serverUrl) async {
    try {
      final raw = await ffi.probeServer(
        serverUrl: serverUrl.trim(),
        spaceKind: ffi_types.MobileSpaceKind.enterprise,
      );
      final map = jsonDecode(raw) as Map<String, dynamic>;
      final branding = EnterpriseBrandingProfile.tryParse(map['branding']);
      controller.applyEnterpriseBranding(branding, serverUrl: serverUrl);
    } catch (_) {
      // Offline or legacy Hub: keep existing cached branding or defaults cleanly.
    }
  }

  /// Called immediately after `POST /api/v0/auth/login` succeeds via Rust Core.
  Future<void> onSignedIn(ffi_types.MobileSpaceSession session) async {
    _resetPreferences();
    final saved = await ffi.listSavedSpaces();
    _syncSavedSpacesToController(saved, activePartitionKey: session.spacePartitionKey);
    controller.signIn(
      user: AppUser(
        id: session.userId,
        displayName: session.displayName ?? session.username ?? session.userId,
        username: session.username ?? session.userId,
      ),
      serverUrl: session.serverUrl,
      mode: ConnectionMode.liveBackend,
    );
    await _activateDraftScope(session.spacePartitionKey);
    await appearance.restore();
    if (session.spaceKind == ffi_types.MobileSpaceKind.enterprise) {
      unawaited(refreshEnterpriseBranding(session.serverUrl));
    } else {
      controller.clearEnterpriseBranding();
    }
    await syncActiveSpace();
    await startLiveStreams();
    unawaited(nativeCalendarSync.loadForActiveSpace(syncIfDue: true));
  }

  /// Pulls `GET /api/v0/client-bootstrap`, sidebar layout (pins + custom
  /// sections), group memberships, avatars, and all real settings/counts.
  Future<void> syncActiveSpace() async {
    try {
      _syncState = ffi_types.SyncState.bootstrapping;
      _lastError = null;
      notifyListeners();

      final scope = controller.activeSpace?.id;
      final snap = await ffi.bootstrapActiveSpace();
      if (scope != controller.activeSpace?.id || !controller.isSignedIn) return;
      _applyBootstrapJson(snap);
      _refreshWatchedActivity();
      unawaited(
        ChatDraftStore.instance.hydrateAll(controller.conversations.map((c) => c.id)),
      );

      // Start fetching real uploaded bot & channel avatars immediately so the
      // directory and chat headers show custom photos without waiting for
      // secondary panel endpoints.
      unawaited(_prefetchAvatars());

      // Hydrate sidebar layout, group members, secondary panels, and real settings concurrently.
      await Future.wait<void>(<Future<void>>[
        _syncSidebarLayout(),
        _syncEnterpriseEffectivePolicy(),
        _syncGroups(),
        syncChannelUnread(),
        _syncOutcomesAndPluginWork(),
        _syncSchedule(),
        _syncLibrary(),
        _syncPlugins(),
        _syncRoutines(),
        _syncServerSettings(),
        _syncImageGenSettings(),
        _syncVoiceSettings(),
        _syncWebProviders(),
        _syncPreferences(),
        _syncNotificationPreferences(),
        _syncBrowserNetwork(),
        _syncTimeZone(),
        _syncSystemVersion(),
        _syncTokenUsage(),
        syncOutboxFromCore(),
      ]);

      // Catch any newly discovered group avatars and drafts after `_syncGroups`.
      unawaited(_prefetchAvatars());
      unawaited(
        ChatDraftStore.instance.hydrateAll(controller.conversations.map((c) => c.id)),
      );

      // Report active foreground presence and register native push token if available.
      final activeSpaceId = controller.activeSpace?.id;
      unawaited(pushAndShare.updatePresence(
        clientId: _installationId,
        active: true,
        activeChannelId: _activeChannelId,
      ));
      if (activeSpaceId != null && activeSpaceId.length == 64) {
        unawaited(pushAndShare.syncNativePushToken(
          installationId: _installationId,
          notificationScope: activeSpaceId,
        ));
      }

      final activeChannel = _activeChannelId;
      if (activeChannel != null) {
        await loadChannelHistory(activeChannel);
      }
    } catch (err) {
      _lastError = err.toString();
      debugPrint('[LiveBackendService] syncActiveSpace failed: $err');
      notifyListeners();
    }
  }

  /// Starts background SSE + Long-Poll engine and wires projection & policy streams.
  Future<void> startLiveStreams() async {
    await stopLiveStreams();
    try {
      _projSub = ffi.subscribeProjections().listen(
        handleProjectionDelta,
        onError: (Object err) {
          debugPrint('[LiveBackendService] projection stream error: $err');
        },
      );

      _policySub = ffi.subscribeSpacePolicy().listen(
        (snap) {
          final paused = snap.connectionState == ffi_types.EnterpriseConnectionState.enterprisePausedOffline ||
              snap.connectionState == ffi_types.EnterpriseConnectionState.blocked;
          controller.setEnterpriseFailClosed(paused);
        },
        onError: (Object err) {
          debugPrint('[LiveBackendService] policy stream error: $err');
        },
      );

      await ffi.startSync();
    } catch (err) {
      debugPrint('[LiveBackendService] startLiveStreams failed: $err');
    }
  }

  Future<void> stopLiveStreams() async {
    _refreshDebounce?.cancel();
    _refreshDebounce = null;
    _fullRefreshPending = false;
    _activityRefreshPending = false;
    _scheduleRefreshPending = false;
    _activityRequests.clear();
    final projSub = _projSub;
    _projSub = null;
    if (projSub != null) unawaited(projSub.cancel());
    final policySub = _policySub;
    _policySub = null;
    if (policySub != null) unawaited(policySub.cancel());
    if (_coreReady) {
      try {
        await ffi.stopSync();
      } catch (_) {}
    }
  }

  void _scheduleRefresh({required bool full, bool activity = false, bool schedule = false}) {
    // A message arriving just after a run transition must not cancel its refresh.
    _fullRefreshPending |= full;
    _activityRefreshPending |= activity;
    _scheduleRefreshPending |= schedule;
    _refreshDebounce ??= Timer(const Duration(milliseconds: 250), () async {
      _refreshDebounce = null;
      final refreshAll = _fullRefreshPending;
      final refreshActivity = _activityRefreshPending;
      final refreshSched = _scheduleRefreshPending;
      _fullRefreshPending = false;
      _activityRefreshPending = false;
      _scheduleRefreshPending = false;
      if (refreshAll) {
        await syncActiveSpace();
      } else {
        if (refreshActivity) {
          _refreshWatchedActivity();
          await _syncActiveRuns();
        }
        final active = _activeChannelId;
        if (active != null) {
          await loadChannelHistory(active);
        }
        await _syncOutcomesAndPluginWork(includeActiveRuns: !refreshActivity);
        if (refreshSched) {
          await _syncSchedule();
        }
        await syncOutboxFromCore();
      }
    });
  }

  /// The profile and its modal sheet share one subscription per bot.
  VoidCallback? watchBotActivity(String botId) {
    if (!controller.isLive) return null;
    _activityWatchers[botId] = (_activityWatchers[botId] ?? 0) + 1;
    if (!_activityRequests.containsKey(botId)) unawaited(refreshBotActivity(botId));
    return () {
      final remaining = (_activityWatchers[botId] ?? 1) - 1;
      if (remaining == 0) {
        _activityWatchers.remove(botId);
        _activityRequests.remove(botId);
      } else {
        _activityWatchers[botId] = remaining;
      }
    };
  }

  /// Handles one real-time projection delta from SSE / long-poll.
  /// Exposed for deterministic cross-device sync tests.
  @visibleForTesting
  void handleProjectionDelta(ffi_types.ProjectionDelta delta) {
    _syncState = delta.syncState;
    notifyListeners();
    if (delta.syncState == ffi_types.SyncState.authRequired) {
      _lastError = 'Session expired (401)';
      notifyListeners();
      return;
    }
    if (delta.topic == 'bot_task.updated') {
      final payload = _decodePayloadMap(delta.payloadJson);
      final botId = _nonEmptyString(payload['botId']);
      final taskId = _nonEmptyString(payload['taskId']);
      if (botId != null) {
        unawaited(fetchBotParallelTasks(botId));
        if (taskId != null && controller.parallelTaskDetailFor(taskId) != null) {
          unawaited(fetchBotParallelTaskDetail(botId, taskId));
        }
      }
      return;
    }
    if (delta.topic == 'side_chat.created' ||
        delta.topic == 'side_chat.updated' ||
        delta.topic == 'side_chat.deleted') {
      final payload = _decodePayloadMap(delta.payloadJson);
      final botId = _nonEmptyString(payload['botId']);
      final channelId = _nonEmptyString(payload['channelId']) ?? delta.entityId;
      if (delta.topic == 'side_chat.deleted' && channelId != null) {
        controller.removeBotSideChat(botId ?? '', channelId);
        ChatDraftStore.instance.clear('channel:$channelId');
      }
      if (botId != null) {
        unawaited(fetchBotSideChats(botId));
      }
      if (delta.topic == 'side_chat.updated' && channelId != null && channelId == _activeChannelId) {
        unawaited(loadChannelHistory(channelId));
      }
      return;
    }
    final activity = delta.topic.startsWith('run.') ||
        delta.topic == 'request.stopped' ||
        delta.topic == 'runtime.recovered' ||
        delta.topic == 'channel.cleared' ||
        delta.topic.startsWith('routine.execution.');
    if (delta.topic == 'settings.preferences.updated') {
      unawaited(_syncPreferences());
    } else if (delta.topic == 'notification.presence.changed') {
      unawaited(_syncNotificationPreferences());
    } else if (delta.topic == 'settings.time_zone.updated') {
      unawaited(_syncTimeZone());
    } else if (delta.topic == 'channel.read') {
      unawaited(syncChannelUnread());
    } else if (delta.topic == 'channel.notification_mute.updated') {
      final payload = _decodePayloadMap(delta.payloadJson);
      final channelId = _nonEmptyString(payload['channelId']) ?? delta.entityId;
      final muted = payload['muted'];
      if (channelId != null && muted is bool) {
        controller.setConversationMuted(channelId, muted);
      }
      unawaited(syncChannelUnread());
    } else if (delta.topic == 'channel.cleared') {
      final payload = _decodePayloadMap(delta.payloadJson);
      final channelId = _nonEmptyString(payload['channelId']) ?? delta.entityId;
      if (channelId != null) {
        _unreadByChannel.remove(channelId);
        controller.markConversationRead(channelId);
      }
      unawaited(syncChannelUnread());
      _scheduleRefresh(activity: true, full: true);
    } else if (delta.topic == 'channel.message.created' || delta.topic == 'message.created') {
      final payload = _decodePayloadMap(delta.payloadJson);
      final channelKind = _nonEmptyString(payload['channelKind'] ?? payload['kind']);
      if (channelKind != 'agent_dm' && channelKind != 'bot_side_chat') {
        final channelId = _nonEmptyString(payload['channelId']) ?? delta.entityId;
        if (channelId != null) {
          final isA2a = payload['a2a'] == true;
          if (!isA2a) {
            final content = payload['content']?.toString().trim();
            final createdAt =
                _nonEmptyString(payload['createdAt'] ?? payload['created_at']) ?? DateTime.now().toUtc().toIso8601String();
            controller.updateConversationActivity(
              channelId,
              lastMessage: content != null && content.isNotEmpty ? LocalizedText.same(content) : null,
              timeLabel: _formatIsoShort(createdAt),
            );
          }
          final senderKind = (payload['senderKind'] ?? '').toString().trim().toLowerCase();
          if (!isA2a && senderKind != 'user' && senderKind != 'system') {
            if (channelId == _activeChannelId) {
              unawaited(markChannelRead(channelId));
            } else {
              unawaited(syncChannelUnread());
            }
          }
        }
      }
      _scheduleRefresh(activity: false, full: false);
    } else if (delta.topic.startsWith('routine.')) {
      unawaited(_syncRoutines());
      if (activity) {
        _scheduleRefresh(activity: true, full: false);
      }
    } else if (delta.topic == 'snapshot.required') {
      _scheduleRefresh(full: true);
    } else if (delta.topic.startsWith('goal.') ||
        delta.topic == 'plugin_work.changed' ||
        delta.topic == 'todo.updated') {
      _scheduleRefresh(
        activity: false,
        full: false,
        schedule: delta.topic == 'goal.schedule.changed' ||
            delta.topic == 'goal.updated' ||
            delta.topic == 'todo.updated',
      );
    } else if (delta.topic.startsWith('message.') ||
        delta.topic.startsWith('channel.') ||
        activity ||
        delta.topic.startsWith('bot.') ||
        delta.topic.startsWith('sidebar.') ||
        delta.topic.startsWith('outcome.')) {
      _scheduleRefresh(
        activity: activity,
        full: delta.topic.startsWith('outcome.') ||
            delta.topic.startsWith('bot.') ||
            delta.topic.startsWith('sidebar.'),
      );
    }
  }

  Map<String, dynamic> _decodePayloadMap(String raw) {
    if (raw.trim().isEmpty) return const <String, dynamic>{};
    try {
      final decoded = jsonDecode(raw);
      if (decoded is Map) return Map<String, dynamic>.from(decoded);
    } catch (_) {}
    return const <String, dynamic>{};
  }

  void _refreshWatchedActivity() {
    for (final id in _activityWatchers.keys) {
      unawaited(refreshBotActivity(id));
      if (!controller.tasksUnsupported) unawaited(fetchBotParallelTasks(id));
      if (!controller.sideChatsUnsupported) unawaited(fetchBotSideChats(id));
    }
  }

  // ---------------------------------------------------------------------------
  // Parallel Tasks & Temporary Sessions (`Spec 023`, 11 REST endpoints)
  // ---------------------------------------------------------------------------

  /// 1. `GET /api/v0/bots/{botId}/tasks?includeCompleted=true&limit=20`
  Future<List<BotTaskSummary>> fetchBotParallelTasks(
    String botId, {
    bool includeCompleted = true,
    int limit = 20,
  }) async {
    if (!controller.isLive) return controller.parallelTasksFor(botId);
    final scope = controller.activeSpace?.id;
    try {
      final raw = await apiRequest(
        method: 'GET',
        apiPath:
            '/api/v0/bots/${Uri.encodeComponent(botId)}/tasks?includeCompleted=$includeCompleted&limit=$limit',
      );
      if (scope != controller.activeSpace?.id) return controller.parallelTasksFor(botId);
      final decoded = jsonDecode(raw);
      final items = decoded is Map && decoded['tasks'] is List
          ? decoded['tasks'] as List
          : (decoded is List ? decoded : const <dynamic>[]);
      final tasks = <BotTaskSummary>[
        for (final item in items.whereType<Map>()) BotTaskSummary.fromJson(item),
      ];
      controller.setTasksUnsupported(false);
      controller.applyBotParallelTasks(botId, tasks);
      return tasks;
    } catch (err) {
      if (_isCollectionRouteUnsupported404(err)) {
        controller.setTasksUnsupported(true);
        return const <BotTaskSummary>[];
      }
      debugPrint('[LiveBackendService] fetchBotParallelTasks($botId) failed: $err');
      return controller.parallelTasksFor(botId);
    }
  }

  /// 2. `POST /api/v0/bots/{botId}/tasks`
  Future<BotTaskSummary> createBotParallelTask(
    String botId, {
    required String prompt,
    String? clientId,
    String? originChannelId,
    String? title,
    String deliveryMode = 'panel',
  }) async {
    final trimmedPrompt = prompt.trim();
    final trimmedTitle = title?.trim();
    final cid = (clientId != null && clientId.isNotEmpty) ? clientId : _nextClientId('task');
    if (!controller.isLive) {
      final now = DateTime.now().toUtc();
      final fallbackTitle = (trimmedTitle != null && trimmedTitle.isNotEmpty)
          ? trimmedTitle
          : (trimmedPrompt.length > 36 ? '${trimmedPrompt.substring(0, 36)}…' : trimmedPrompt);
      final created = BotTaskSummary(
        id: 'local-task-${now.microsecondsSinceEpoch}',
        botId: botId,
        originChannelId: originChannelId ?? controller.conversationForBot(botId)?.id ?? '',
        originChannelKind: controller.sideChatByChannelId(originChannelId ?? '') != null ? 'bot_side_chat' : 'bot_dm',
        originChannelName: controller.sideChatByChannelId(originChannelId ?? '')?.name,
        title: fallbackTitle,
        status: 'running',
        deliveryMode: deliveryMode,
        createdAt: now,
        updatedAt: now,
      );
      controller.upsertBotParallelTask(created);
      return created;
    }
    final raw = await apiRequest(
      method: 'POST',
      apiPath: '/api/v0/bots/${Uri.encodeComponent(botId)}/tasks',
      bodyJson: jsonEncode(<String, Object?>{
        'prompt': trimmedPrompt,
        'clientId': cid,
        if (originChannelId != null && originChannelId.isNotEmpty) 'originChannelId': originChannelId,
        if (trimmedTitle != null && trimmedTitle.isNotEmpty) 'title': trimmedTitle,
        'deliveryMode': deliveryMode,
      }),
    );
    final decoded = jsonDecode(raw);
    final map = decoded is Map && decoded['task'] is Map
        ? decoded['task'] as Map
        : (decoded is Map ? decoded : const <String, dynamic>{});
    final task = BotTaskSummary.fromJson(map);
    controller.setTasksUnsupported(false);
    controller.upsertBotParallelTask(task);
    return task;
  }

  /// 3. `GET /api/v0/bots/{botId}/tasks/{taskId}`
  /// A 404 on a single task only refreshes the list; it NEVER hides parallel tasks UI.
  Future<BotTaskDetail?> fetchBotParallelTaskDetail(String botId, String taskId) async {
    if (!controller.isLive) {
      final cached = controller.parallelTaskDetailFor(taskId);
      if (cached != null) return cached;
      final summary = controller.parallelTasksFor(botId).where((t) => t.id == taskId).firstOrNull;
      if (summary == null) return null;
      final detail = BotTaskDetail(summary: summary);
      controller.applyBotParallelTaskDetail(detail);
      return detail;
    }
    try {
      final raw = await apiRequest(
        method: 'GET',
        apiPath: '/api/v0/bots/${Uri.encodeComponent(botId)}/tasks/${Uri.encodeComponent(taskId)}',
      );
      final decoded = jsonDecode(raw);
      final map = decoded is Map && decoded['task'] is Map
          ? decoded['task'] as Map
          : (decoded is Map ? decoded : null);
      if (map == null) return null;
      final detail = BotTaskDetail.fromJson(map);
      controller.applyBotParallelTaskDetail(detail);
      return detail;
    } catch (err) {
      if (_isHttp404(err)) {
        controller.removeBotParallelTask(botId, taskId);
        unawaited(fetchBotParallelTasks(botId));
        return null;
      }
      debugPrint('[LiveBackendService] fetchBotParallelTaskDetail($botId, $taskId) failed: $err');
      rethrow;
    }
  }

  /// 4. `POST /api/v0/bots/{botId}/tasks/{taskId}/messages`
  Future<BotTaskMessageDeliveryResult> sendBotParallelTaskMessage(
    String botId,
    String taskId, {
    required String content,
    String? clientId,
    int? generation,
  }) async {
    final trimmed = content.trim();
    final cid = (clientId != null && clientId.isNotEmpty) ? clientId : _nextClientId('tmsg');
    if (!controller.isLive) {
      final now = DateTime.now().toUtc();
      final existing = controller.parallelTasksFor(botId).where((t) => t.id == taskId).firstOrNull ??
          BotTaskSummary(
            id: taskId,
            botId: botId,
            originChannelId: controller.conversationForBot(botId)?.id ?? '',
            title: taskId,
            status: 'running',
            createdAt: now,
            updatedAt: now,
          );
      final wasFinished = existing.isCompleted || existing.isFailed;
      final delivery = existing.isWaitingApproval
          ? 'waiting_approval'
          : (wasFinished ? 'resumed' : 'queued');
      final nextTask = wasFinished
          ? existing.copyWith(
              status: 'queued',
              generation: existing.generation + 1,
              clearLastError: true,
              updatedAt: now,
            )
          : existing.copyWith(updatedAt: now);
      final prevDetail = controller.parallelTaskDetailFor(taskId) ?? BotTaskDetail(summary: existing);
      final msg = BotTaskMessage(
        id: 'local-tmsg-${now.microsecondsSinceEpoch}',
        subagentId: existing.activeSubagentId ?? 'sub-$taskId',
        taskId: taskId,
        senderKind: 'user_steer',
        clientId: cid,
        sequence: prevDetail.messages.length + 1,
        content: trimmed,
        createdAt: now,
      );
      controller.applyBotParallelTaskDetail(
        prevDetail.copyWith(
          summary: nextTask,
          messages: <BotTaskMessage>[...prevDetail.messages, msg],
        ),
      );
      return BotTaskMessageDeliveryResult(task: nextTask, message: msg, delivery: delivery);
    }
    try {
      final raw = await apiRequest(
        method: 'POST',
        apiPath: '/api/v0/bots/${Uri.encodeComponent(botId)}/tasks/${Uri.encodeComponent(taskId)}/messages',
        bodyJson: jsonEncode(<String, Object?>{
          'content': trimmed,
          'clientId': cid,
          if (generation != null) 'generation': generation,
        }),
      );
      final decoded = jsonDecode(raw) as Map<dynamic, dynamic>;
      final task = BotTaskSummary.fromJson(decoded['task'] as Map<dynamic, dynamic>);
      final message = decoded['message'] is Map ? BotTaskMessage.fromJson(decoded['message'] as Map) : null;
      final delivery = (decoded['delivery'] ?? 'queued').toString();
      final duplicate = decoded['duplicate'] == true;
      final prevDetail = controller.parallelTaskDetailFor(taskId);
      if (prevDetail != null) {
        final nextMessages = message == null || prevDetail.messages.any((m) => m.id == message.id)
            ? prevDetail.messages
            : <BotTaskMessage>[...prevDetail.messages, message];
        controller.applyBotParallelTaskDetail(prevDetail.copyWith(summary: task, messages: nextMessages));
      } else {
        controller.upsertBotParallelTask(task);
      }
      return BotTaskMessageDeliveryResult(
        task: task,
        message: message,
        delivery: delivery,
        duplicate: duplicate,
      );
    } catch (err) {
      if (_isHttp404(err)) {
        unawaited(fetchBotParallelTasks(botId));
      }
      rethrow;
    }
  }

  /// 5. `POST /api/v0/bots/{botId}/tasks/{taskId}/stop`
  Future<BotTaskStopResult> stopBotParallelTask(
    String botId,
    String taskId, {
    int? generation,
  }) async {
    if (!controller.isLive) {
      final now = DateTime.now().toUtc();
      final existing = controller.parallelTasksFor(botId).where((t) => t.id == taskId).firstOrNull;
      final updated = (existing ??
              BotTaskSummary(
                id: taskId,
                botId: botId,
                originChannelId: '',
                title: taskId,
                status: 'cancelled',
                createdAt: now,
                updatedAt: now,
              ))
          .copyWith(status: 'cancelled', updatedAt: now, completedAt: now);
      controller.upsertBotParallelTask(updated);
      return BotTaskStopResult(task: updated);
    }
    try {
      final raw = await apiRequest(
        method: 'POST',
        apiPath: '/api/v0/bots/${Uri.encodeComponent(botId)}/tasks/${Uri.encodeComponent(taskId)}/stop',
        bodyJson: jsonEncode(<String, Object?>{
          if (generation != null) 'generation': generation,
        }),
      );
      final decoded = jsonDecode(raw) as Map<dynamic, dynamic>;
      final task = BotTaskSummary.fromJson(decoded['task'] as Map<dynamic, dynamic>);
      controller.upsertBotParallelTask(task);
      return BotTaskStopResult(
        task: task,
        cancelTransportPending: decoded['cancelTransportPending'] == true,
      );
    } catch (err) {
      if (_isHttp404(err)) {
        unawaited(fetchBotParallelTasks(botId));
      }
      rethrow;
    }
  }

  /// 6. `POST /api/v0/bots/{botId}/tasks/{taskId}/view`
  Future<BotTaskSummary?> markBotParallelTaskViewed(
    String botId,
    String taskId, {
    int? generation,
  }) async {
    if (!controller.isLive) {
      final existing = controller.parallelTasksFor(botId).where((t) => t.id == taskId).firstOrNull;
      if (existing == null) return null;
      final updated = existing.copyWith(
        hasUnreadResult: false,
        viewedGeneration: generation ?? existing.generation,
      );
      controller.upsertBotParallelTask(updated);
      return updated;
    }
    try {
      final raw = await apiRequest(
        method: 'POST',
        apiPath: '/api/v0/bots/${Uri.encodeComponent(botId)}/tasks/${Uri.encodeComponent(taskId)}/view',
        bodyJson: jsonEncode(<String, Object?>{
          if (generation != null) 'generation': generation,
        }),
      );
      final decoded = jsonDecode(raw);
      final map = decoded is Map && decoded['task'] is Map
          ? decoded['task'] as Map
          : (decoded is Map ? decoded : null);
      if (map == null) return null;
      final task = BotTaskSummary.fromJson(map);
      controller.upsertBotParallelTask(task);
      return task;
    } catch (err) {
      if (_isHttp404(err)) {
        unawaited(fetchBotParallelTasks(botId));
        return null;
      }
      debugPrint('[LiveBackendService] markBotParallelTaskViewed($botId, $taskId) failed: $err');
      return null;
    }
  }

  /// 7. `POST /api/v0/bots/{botId}/tasks/{taskId}/share`
  Future<BotTaskShareResult> shareBotParallelTaskResult(
    String botId,
    String taskId, {
    int? generation,
  }) async {
    if (!controller.isLive) {
      final existing = controller.parallelTasksFor(botId).where((t) => t.id == taskId).firstOrNull;
      if (existing != null && existing.originChannelId.isNotEmpty) {
        final summary = existing.resultSummary ?? existing.title;
        controller.applyMessages(existing.originChannelId, <ChatMessage>[
          ...controller.messagesFor(existing.originChannelId),
          ChatMessage(
            id: 'shared-task-${existing.id}-${DateTime.now().microsecondsSinceEpoch}',
            conversationId: existing.originChannelId,
            role: ChatRole.assistant,
            kind: ChatBlockKind.text,
            text: LocalizedText.same('**${existing.title}**\n\n$summary'),
          ),
        ]);
      }
      return const BotTaskShareResult();
    }
    try {
      final raw = await apiRequest(
        method: 'POST',
        apiPath: '/api/v0/bots/${Uri.encodeComponent(botId)}/tasks/${Uri.encodeComponent(taskId)}/share',
        bodyJson: jsonEncode(<String, Object?>{
          if (generation != null) 'generation': generation,
        }),
      );
      final decoded = jsonDecode(raw) as Map<dynamic, dynamic>;
      final msg = decoded['message'] is Map ? Map<String, dynamic>.from(decoded['message'] as Map) : null;
      final task = controller.parallelTasksFor(botId).where((t) => t.id == taskId).firstOrNull;
      if (task != null && task.originChannelId.isNotEmpty && _activeChannelId == task.originChannelId) {
        unawaited(loadChannelHistory(task.originChannelId));
      }
      return BotTaskShareResult(message: msg, duplicate: decoded['duplicate'] == true);
    } catch (err) {
      if (_isHttp404(err)) {
        unawaited(fetchBotParallelTasks(botId));
      }
      rethrow;
    }
  }

  /// 7b. `DELETE /api/v0/bots/{botId}/tasks/{taskId}`
  Future<void> deleteBotParallelTask(String botId, String taskId) async {
    controller.removeBotParallelTask(botId, taskId);
    ChatDraftStore.instance.clear('task:$taskId');
    if (!controller.isLive) return;
    try {
      await apiRequest(
        method: 'DELETE',
        apiPath: '/api/v0/bots/${Uri.encodeComponent(botId)}/tasks/${Uri.encodeComponent(taskId)}',
      );
    } catch (err) {
      if (_isHttp404(err)) {
        unawaited(fetchBotParallelTasks(botId));
        return;
      }
      debugPrint('[LiveBackendService] deleteBotParallelTask($botId, $taskId) failed: $err');
    }
  }

  /// 7c. `DELETE /api/v0/bots/{botId}/tasks` — clear all finished parallel tasks.
  Future<void> clearFinishedBotTasks(String botId) async {
    final finishedIds = controller
        .parallelTasksFor(botId)
        .where((t) => !t.isActive)
        .map((t) => t.id)
        .toList(growable: false);
    for (final id in finishedIds) {
      controller.removeBotParallelTask(botId, id);
      ChatDraftStore.instance.clear('task:$id');
    }
    if (!controller.isLive) return;
    try {
      await apiRequest(
        method: 'DELETE',
        apiPath: '/api/v0/bots/${Uri.encodeComponent(botId)}/tasks',
      );
    } catch (err) {
      if (_isHttp404(err)) {
        unawaited(fetchBotParallelTasks(botId));
        return;
      }
      debugPrint('[LiveBackendService] clearFinishedBotTasks($botId) failed: $err');
    }
  }

  /// 8. `GET /api/v0/bots/{botId}/side-chats`
  Future<List<SideChatSummary>> fetchBotSideChats(String botId) async {
    if (!controller.isLive) return controller.sideChatsFor(botId);
    final scope = controller.activeSpace?.id;
    try {
      final raw = await apiRequest(
        method: 'GET',
        apiPath: '/api/v0/bots/${Uri.encodeComponent(botId)}/side-chats',
      );
      if (scope != controller.activeSpace?.id) return controller.sideChatsFor(botId);
      final decoded = jsonDecode(raw);
      final items = decoded is Map && decoded['sideChats'] is List
          ? decoded['sideChats'] as List
          : (decoded is List ? decoded : const <dynamic>[]);
      final sideChats = <SideChatSummary>[
        for (final item in items.whereType<Map>()) SideChatSummary.fromJson(item),
      ];
      controller.setSideChatsUnsupported(false);
      controller.applyBotSideChats(botId, sideChats);
      return sideChats;
    } catch (err) {
      if (_isCollectionRouteUnsupported404(err)) {
        controller.setSideChatsUnsupported(true);
        return const <SideChatSummary>[];
      }
      debugPrint('[LiveBackendService] fetchBotSideChats($botId) failed: $err');
      return controller.sideChatsFor(botId);
    }
  }

  /// 9. `POST /api/v0/bots/{botId}/side-chats`
  Future<SideChatSummary> createBotSideChat(
    String botId, {
    String? clientId,
    String? name,
    String? initialMessage,
    String deliveryMode = 'panel',
  }) async {
    final trimmedName = name?.trim();
    final trimmedInitial = initialMessage?.trim();
    final cid = (clientId != null && clientId.isNotEmpty) ? clientId : _nextClientId('sidechat');
    if (!controller.isLive) {
      final now = DateTime.now().toUtc();
      final existingCount = controller.sideChatsFor(botId).length;
      final defaultName = controller.locale == AppLocale.zh
          ? '临时会话 ${existingCount + 1}'
          : 'Temporary session ${existingCount + 1}';
      final created = SideChatSummary(
        channelId: 'side-$botId-${now.microsecondsSinceEpoch}-${_clientIdSeq++}',
        botId: botId,
        name: (trimmedName != null && trimmedName.isNotEmpty) ? trimmedName : defaultName,
        isOpen: true,
        unreadCount: 0,
        lastMessagePreview: trimmedInitial,
        activeTaskCount: 0,
        createdAt: now,
        updatedAt: now,
      );
      controller.upsertBotSideChat(created);
      if (trimmedInitial != null && trimmedInitial.isNotEmpty) {
        controller.sendMessage(created.channelId, trimmedInitial);
      }
      return created;
    }
    final raw = await apiRequest(
      method: 'POST',
      apiPath: '/api/v0/bots/${Uri.encodeComponent(botId)}/side-chats',
      bodyJson: jsonEncode(<String, Object?>{
        'clientId': cid,
        if (trimmedName != null && trimmedName.isNotEmpty) 'name': trimmedName,
        if (trimmedInitial != null && trimmedInitial.isNotEmpty) 'initialMessage': trimmedInitial,
        'deliveryMode': deliveryMode,
      }),
    );
    final decoded = jsonDecode(raw);
    final map = decoded is Map && decoded['sideChat'] is Map
        ? decoded['sideChat'] as Map
        : (decoded is Map ? decoded : const <String, dynamic>{});
    final sideChat = SideChatSummary.fromJson(map);
    controller.setSideChatsUnsupported(false);
    controller.upsertBotSideChat(sideChat);
    return sideChat;
  }

  /// 10. `PATCH /api/v0/bots/{botId}/side-chats/{channelId}`
  /// Single-item 404 refreshes the list without setting `sideChatsUnsupported`.
  Future<SideChatSummary?> updateBotSideChat(
    String botId,
    String channelId, {
    String? name,
    bool? isOpen,
  }) async {
    if (!controller.isLive) {
      final existing = controller.sideChatByChannelId(channelId);
      if (existing == null) return null;
      final updated = existing.copyWith(
        name: name?.trim().isNotEmpty == true ? name!.trim() : existing.name,
        isOpen: isOpen ?? existing.isOpen,
        updatedAt: DateTime.now().toUtc(),
      );
      controller.upsertBotSideChat(updated);
      return updated;
    }
    try {
      final raw = await apiRequest(
        method: 'PATCH',
        apiPath: '/api/v0/bots/${Uri.encodeComponent(botId)}/side-chats/${Uri.encodeComponent(channelId)}',
        bodyJson: jsonEncode(<String, Object?>{
          if (name != null) 'name': name,
          if (isOpen != null) 'isOpen': isOpen,
        }),
      );
      final decoded = jsonDecode(raw);
      final map = decoded is Map && decoded['sideChat'] is Map
          ? decoded['sideChat'] as Map
          : (decoded is Map ? decoded : null);
      if (map == null) return null;
      final updated = SideChatSummary.fromJson(map);
      controller.upsertBotSideChat(updated);
      return updated;
    } catch (err) {
      if (_isHttp404(err)) {
        unawaited(fetchBotSideChats(botId));
        return null;
      }
      rethrow;
    }
  }

  /// 11. `DELETE /api/v0/bots/{botId}/side-chats/{channelId}`
  /// Single-item 404 refreshes the list without setting `sideChatsUnsupported`.
  Future<SideChatDeleteResult> deleteBotSideChat(String botId, String channelId) async {
    if (!controller.isLive) {
      controller.removeBotSideChat(botId, channelId);
      ChatDraftStore.instance.clear('channel:$channelId');
      return SideChatDeleteResult(channelId: channelId);
    }
    try {
      final raw = await apiRequest(
        method: 'DELETE',
        apiPath: '/api/v0/bots/${Uri.encodeComponent(botId)}/side-chats/${Uri.encodeComponent(channelId)}',
      );
      final decoded = jsonDecode(raw) as Map<dynamic, dynamic>;
      controller.removeBotSideChat(botId, channelId);
      ChatDraftStore.instance.clear('channel:$channelId');
      return SideChatDeleteResult(
        ok: decoded['ok'] != false,
        deleted: decoded['deleted'] == true,
        deleting: decoded['deleting'] == true,
        channelId: (decoded['channelId'] ?? channelId).toString(),
        cancelTransportPending: decoded['cancelTransportPending'] == true,
      );
    } catch (err) {
      if (_isHttp404(err)) {
        controller.removeBotSideChat(botId, channelId);
        ChatDraftStore.instance.clear('channel:$channelId');
        unawaited(fetchBotSideChats(botId));
        return SideChatDeleteResult(ok: true, deleted: true, channelId: channelId);
      }
      rethrow;
    }
  }

  Future<String> fetchBotActivity(String botId) =>
      ffi.apiRequest(method: 'GET', apiPath: '/api/v0/activity/panel/bots/${Uri.encodeComponent(botId)}');

  Future<Map<String, String>> fetchReplyPreviews(String channelId, List<ChannelActivityRun> active) async {
    if (!controller.isLive || !controller.settings.streamReplies || active.isEmpty) return const {};
    final raw = await ffi.apiRequest(
      method: 'GET',
      apiPath: '/api/v0/channels/${Uri.encodeComponent(channelId)}/reply-preview',
    );
    final data = jsonDecode(raw) as Map<String, dynamic>;
    final items = data['previews'] as List? ?? [data];
    final previews = <String, String>{};
    for (final item in items.whereType<Map<String, dynamic>>()) {
      if (item['active'] != true || item['retracted'] == true) continue;
      final botId = item['botId'];
      final runId = item['runId'];
      final text = item['text'];
      if (botId is! String || text is! String || text.isEmpty) continue;
      if (active.any((run) => run.botId == botId && (runId == null || run.runId == runId))) {
        previews[botId] = text;
      }
    }
    return previews;
  }

  /// Fetches live channel run activity (`GET /api/v0/channels/{id}/activity`)
  /// matching desktop `ChatView` thinking/tool status polling.
  Future<List<ChannelActivityRun>> fetchChannelActivity(String channelId) async {
    if (!controller.isLive) return const <ChannelActivityRun>[];
    final raw = await ffi.apiRequest(
      method: 'GET',
      apiPath: '/api/v0/channels/${Uri.encodeComponent(channelId)}/activity',
    );
    return parseChannelActivityRuns(jsonDecode(raw));
  }

  Future<String> fetchActivityTaskDetailRaw(String taskId) =>
      ffi.apiRequest(method: 'GET', apiPath: '/api/v0/activity/panel/tasks/${Uri.encodeComponent(taskId)}');

  Future<ActivityRunDetail?> fetchActivityTaskDetail(String taskId) async {
    if (!controller.isLive) return controller.runDetailFor(taskId);
    final raw = jsonDecode(await fetchActivityTaskDetailRaw(taskId));
    if (raw is! Map) return null;
    final detail = parseActivityTaskDetail(raw);
    controller.applyRunDetail(taskId, detail);
    return detail;
  }

  Future<void> refreshBotActivity(String botId) async {
    if (!controller.isLive || !controller.isSignedIn || controller.botById(botId) == null) return;
    final space = controller.activeSpace?.id;
    final request = Object();
    _activityRequests[botId] = request;
    bool current() =>
        _activityRequests[botId] == request &&
        controller.isLive &&
        controller.isSignedIn &&
        controller.activeSpace?.id == space &&
        controller.botById(botId) != null;
    try {
      final panel = jsonDecode(await fetchBotActivity(botId));
      if (!current() || panel is! Map || panel['today'] is! List) return;
      // The server keeps unresolved runs in today even across midnight.
      controller.applyBotTasks(botId, activeTasksFromRuns(panel['today'] as List, botId: botId));
      controller.applyBotRunLogs(botId, activityRunsFromPanel(panel, botId: botId));
    } catch (error) {
      // Retain the bootstrap snapshot on a transient network failure.
      if (current() && error is ffi_err.MobileError && const {401, 403, 404}.contains(error.httpStatus)) {
        controller.applyBotTasks(botId, const []);
        controller.applyBotRunLogs(botId, const []);
      }
    } finally {
      if (_activityRequests[botId] == request) _activityRequests.remove(botId);
    }
  }

  // ---------------------------------------------------------------------------
  // Bot Settings, Identity Revisions, Computers & Screen Takeover
  // ---------------------------------------------------------------------------

  /// Fetches authoritative bot detail (`GET /api/v0/bots/{id}`).
  Future<BotProfile?> fetchBotDetail(String botId) async {
    if (!controller.isLive) return controller.botById(botId);
    final raw = jsonDecode(await ffi.apiRequest(method: 'GET', apiPath: '/api/v0/bots/${Uri.encodeComponent(botId)}'));
    final botMap = raw is Map && raw['bot'] is Map ? raw['bot'] as Map : (raw is Map ? raw : null);
    if (botMap == null) return null;
    final parsed = parseBotProfileFromJson(
      botMap,
      existing: controller.botById(botId),
      working: controller.botById(botId)?.working ?? false,
    );
    if (parsed != null) {
      controller.updateBot(parsed);
      unawaited(_prefetchAvatars());
    }
    return parsed;
  }

  /// Auto-saves partial bot settings via `PATCH /api/v0/bots/{id}`.
  Future<BotProfile?> patchBot(String botId, Map<String, Object?> patch) async {
    if (!controller.isLive) return controller.botById(botId);
    final raw = jsonDecode(
      await ffi.apiRequest(
        method: 'PATCH',
        apiPath: '/api/v0/bots/${Uri.encodeComponent(botId)}',
        bodyJson: jsonEncode(patch),
      ),
    );
    final botMap = raw is Map && raw['bot'] is Map ? raw['bot'] as Map : (raw is Map ? raw : null);
    if (botMap == null) return null;
    final parsed = parseBotProfileFromJson(
      botMap,
      existing: controller.botById(botId),
      working: controller.botById(botId)?.working ?? false,
    );
    if (parsed != null) {
      controller.updateBot(parsed);
      unawaited(_prefetchAvatars());
    }
    return parsed;
  }

  /// Deletes a bot via `DELETE /api/v0/bots/{id}`.
  Future<void> deleteBot(String botId) async {
    if (controller.isLive) {
      await ffi.apiRequest(method: 'DELETE', apiPath: '/api/v0/bots/${Uri.encodeComponent(botId)}');
    }
    controller.removeBot(botId);
  }

  /// Applies a `GET/PATCH /api/v0/profile` style response to the signed-in user and prefetches the photo.
  void _applyProfileJson(Object? decoded) {
    if (decoded is! Map) return;
    final name = decoded['displayName']?.toString().trim() ?? '';
    final avatar = decoded['avatarUrl']?.toString() ?? '';
    final address = decoded['addressName']?.toString().trim() ?? '';
    controller.updateUserProfile(
      addressName: address.isEmpty ? null : address,
      clearAddressName: address.isEmpty,
      displayName: name.isEmpty ? null : name,
      avatarUrl: avatar.isEmpty ? null : avatar,
      clearAvatarUrl: avatar.isEmpty,
    );
    if (avatar.isNotEmpty && controller.avatarBytesFor(avatar) == null && _avatarInFlight.add(avatar)) {
      unawaited(_fetchOneAvatar(avatar));
    }
  }

  /// Refreshes the signed-in user's profile (`GET /api/v0/profile`).
  Future<void> refreshProfile() async {
    if (!controller.isLive || controller.isEnterprise) return;
    try {
      _applyProfileJson(jsonDecode(await ffi.apiRequest(method: 'GET', apiPath: '/api/v0/profile')));
    } catch (err) {
      debugPrint('[LiveBackendService] refreshProfile skipped: $err');
    }
  }

  /// Sets the display name and/or the bot form of address (`''` clears it) via `PATCH /api/v0/profile`.
  Future<void> updateProfile({String? displayName, String? addressName}) async {
    if (!controller.isLive) {
      controller.updateUserProfile(
        displayName: displayName,
        addressName: (addressName == null || addressName.isEmpty) ? null : addressName,
        clearAddressName: addressName != null && addressName.isEmpty,
      );
      return;
    }
    final raw = await ffi.apiRequest(
      method: 'PATCH',
      apiPath: '/api/v0/profile',
      bodyJson: jsonEncode(<String, Object?>{
        if (displayName != null) 'displayName': displayName,
        if (addressName != null) 'addressName': addressName,
      }),
    );
    _applyProfileJson(jsonDecode(raw));
  }

  /// Uploads the user's avatar via `PUT /api/v0/profile/avatar` (raw image bytes, 1 B..5 MiB).
  Future<void> uploadProfileAvatar(Uint8List bytes, String mimeType) async {
    if (!controller.isLive) return;
    final raw = await ffi.apiUploadBytes(
      method: 'PUT',
      apiPath: '/api/v0/profile/avatar',
      contentType: mimeType,
      body: bytes,
    );
    final decoded = jsonDecode(raw);
    // The new `?v=` URL is unique per image, so seed the cache with the bytes we just uploaded.
    if (decoded is Map && decoded['avatarUrl'] != null) {
      controller.putAvatarBytes(decoded['avatarUrl'].toString(), bytes);
    }
    _applyProfileJson(decoded);
  }

  /// Removes the user's avatar via `DELETE /api/v0/profile/avatar`.
  Future<void> deleteProfileAvatar() async {
    if (!controller.isLive) {
      controller.updateUserProfile(clearAvatarUrl: true);
      return;
    }
    _applyProfileJson(jsonDecode(await ffi.apiRequest(method: 'DELETE', apiPath: '/api/v0/profile/avatar')));
  }

  /// Uploads a bot photo via `PUT /api/v0/bots/{id}/avatar` (raw image bytes, 1 B..5 MiB) through
  /// the Rust core's authenticated binary upload channel, then refreshes the cached avatar.
  Future<BotProfile?> uploadBotAvatar(String botId, Uint8List bytes, String mimeType) async {
    if (!controller.isLive) return controller.botById(botId);
    final raw = jsonDecode(
      await ffi.apiUploadBytes(
        method: 'PUT',
        apiPath: '/api/v0/bots/${Uri.encodeComponent(botId)}/avatar',
        contentType: mimeType,
        body: bytes,
      ),
    );
    final botMap = raw is Map && raw['bot'] is Map ? raw['bot'] as Map : (raw is Map ? raw : null);
    if (botMap == null) return null;
    final parsed = parseBotProfileFromJson(
      botMap,
      existing: controller.botById(botId),
      working: controller.botById(botId)?.working ?? false,
    );
    if (parsed != null) {
      controller.updateBot(parsed);
      unawaited(_prefetchAvatars());
    }
    return parsed;
  }

  /// Removes a bot's custom uploaded photo via `DELETE /api/v0/bots/{id}/avatar`.
  Future<BotProfile?> deleteBotAvatar(String botId) async {
    if (!controller.isLive) return controller.botById(botId);
    final raw = jsonDecode(
      await ffi.apiRequest(method: 'DELETE', apiPath: '/api/v0/bots/${Uri.encodeComponent(botId)}/avatar'),
    );
    final botMap = raw is Map && raw['bot'] is Map ? raw['bot'] as Map : null;
    if (botMap == null) return null;
    final parsed = parseBotProfileFromJson(
      botMap,
      existing: controller.botById(botId),
      working: controller.botById(botId)?.working ?? false,
    );
    if (parsed != null) controller.updateBot(parsed);
    return parsed;
  }

  /// Lists identity revision history (`GET /api/v0/bots/{id}/identity/revisions`).
  Future<List<BotIdentityRevisionItem>> listBotIdentityRevisions(String botId) async {
    if (!controller.isLive) return const <BotIdentityRevisionItem>[];
    final raw = jsonDecode(
      await ffi.apiRequest(method: 'GET', apiPath: '/api/v0/bots/${Uri.encodeComponent(botId)}/identity/revisions'),
    );
    final list =
        raw is Map && raw['revisions'] is List ? raw['revisions'] as List : (raw is List ? raw : const <dynamic>[]);
    final out = <BotIdentityRevisionItem>[];
    for (final item in list.whereType<Map>()) {
      final id = (item['id'] ?? '').toString();
      if (id.isEmpty) continue;
      final content = (item['content'] ?? '').toString();
      out.add(
        BotIdentityRevisionItem(
          id: id,
          botId: (item['botId'] ?? botId).toString(),
          source: (item['source'] ?? 'owner').toString(),
          content: content,
          charCount: (item['charCount'] as num?)?.toInt() ?? content.length,
          createdAt: DateTime.tryParse((item['createdAt'] ?? '').toString()) ?? DateTime.now(),
          restoredFromId: item['restoredFromId']?.toString(),
        ),
      );
    }
    return out;
  }

  /// Restores an identity revision (`POST /api/v0/bots/{id}/identity/revisions/{rid}/restore`).
  Future<BotProfile?> restoreBotIdentityRevision(String botId, String revisionId) async {
    if (!controller.isLive) return controller.botById(botId);
    final raw = jsonDecode(
      await ffi.apiRequest(
        method: 'POST',
        apiPath:
            '/api/v0/bots/${Uri.encodeComponent(botId)}/identity/revisions/${Uri.encodeComponent(revisionId)}/restore',
        bodyJson: '{}',
      ),
    );
    if (raw is Map && raw['bot'] is Map) {
      final parsed = parseBotProfileFromJson(
        raw['bot'] as Map,
        existing: controller.botById(botId),
        working: controller.botById(botId)?.working ?? false,
      );
      if (parsed != null) {
        controller.updateBot(parsed);
        return parsed;
      }
    }
    return fetchBotDetail(botId);
  }

  /// Lists available execution environments (`GET /api/v0/execution-environments` or enterprise computers).
  Future<List<CloudComputerInfo>> listExecutionEnvironments() async {
    if (!controller.isLive) return controller.computers;
    try {
      final path = controller.isEnterprise ? '/api/v0/enterprise/me/computers' : '/api/v0/execution-environments';
      final raw = jsonDecode(await ffi.apiRequest(method: 'GET', apiPath: path));
      final list = raw is Map
          ? (raw['computers'] as List? ?? raw['environments'] as List? ?? raw['items'] as List? ?? const <dynamic>[])
          : (raw is List ? raw : const <dynamic>[]);
      final out = <CloudComputerInfo>[];
      for (final item in list.whereType<Map>()) {
        final id = (item['id'] ?? '').toString();
        if (id.isEmpty) continue;
        final lifecycle = (item['lifecycleState'] ?? item['lifecycle_state'] ?? 'ready').toString();
        final status = (item['status'] ?? lifecycle).toString();
        out.add(
          CloudComputerInfo(
            id: id,
            name: (item['name'] ?? id).toString(),
            isDefault: item['isDefault'] == true || item['role'] == 'default',
            lifecycleState: lifecycle,
            status: status,
            notes: item['notes']?.toString(),
          ),
        );
      }
      controller.applyComputers(out);
      return out;
    } catch (_) {
      return controller.computers;
    }
  }

  /// Fetches connected model catalog from `GET /api/v0/server-settings` (personal space only).
  Future<List<BotModelCatalogEntry>> fetchInferenceCatalog({String? providerId}) async {
    if (!controller.isLive || controller.isEnterprise) return const <BotModelCatalogEntry>[];
    try {
      final query =
          providerId != null && providerId.isNotEmpty ? '?providerId=${Uri.encodeQueryComponent(providerId)}' : '';
      final raw = jsonDecode(await ffi.apiRequest(method: 'GET', apiPath: '/api/v0/server-settings$query'));
      if (raw is! Map) return const <BotModelCatalogEntry>[];
      final providersRaw = (raw['providers'] as List? ?? const <dynamic>[]).whereType<Map>();
      final providerNames = <String, String>{};
      final providerIcons = <String, String?>{};
      final out = <BotModelCatalogEntry>[];
      for (final p in providersRaw) {
        final pid = (p['id'] ?? '').toString();
        if (pid.isEmpty) continue;
        final pname = (p['displayName'] ?? pid).toString();
        final picon = (p['icon'] ?? '').toString().trim();
        providerNames[pid] = pname;
        providerIcons[pid] = picon.isEmpty ? null : picon;
        if (p['connected'] != true && p['enabled'] != true) continue;
        final rec = (p['recommendedModels'] as List? ?? const <dynamic>[]).map((e) => e.toString());
        for (final mid in rec) {
          if (mid.isEmpty) continue;
          out.add(
            BotModelCatalogEntry(
              providerId: pid,
              providerName: pname,
              modelId: mid,
              modelName: mid,
              providerIcon: providerIcons[pid],
            ),
          );
        }
      }
      final modelsRaw = (raw['models'] as List? ?? const <dynamic>[]).whereType<Map>();
      final existing = out.map((e) => '${e.providerId}:${e.modelId}').toSet();
      for (final m in modelsRaw) {
        final mid = (m['id'] ?? '').toString();
        final pid = (m['providerId'] ?? providerId ?? '').toString();
        if (mid.isEmpty || pid.isEmpty) continue;
        final key = '$pid:$mid';
        if (existing.contains(key)) continue;
        existing.add(key);
        final levels = (m['reasoningLevels'] as List? ?? const <dynamic>[]).map((e) => e.toString()).toList();
        out.add(
          BotModelCatalogEntry(
            providerId: pid,
            providerName: providerNames[pid] ?? pid,
            modelId: mid,
            modelName: (m['name'] ?? mid).toString(),
            reasoningLevels: levels,
            providerIcon: providerIcons[pid],
          ),
        );
      }
      return out;
    } catch (_) {
      return const <BotModelCatalogEntry>[];
    }
  }

  /// Checks whether the bot's cloud computer has a live VNC ticket available (`POST /api/v0/bots/{id}/screen/vnc-ticket`).
  Future<Map<String, dynamic>?> issueVncTicket(String botId, {String? controlId, int? generation}) async {
    if (!controller.isLive) return null;
    final body = <String, Object?>{
      if (controlId != null) 'controlId': controlId,
      if (generation != null) 'generation': generation,
    };
    final raw = jsonDecode(
      await ffi.apiRequest(
        method: 'POST',
        apiPath: '/api/v0/bots/${Uri.encodeComponent(botId)}/screen/vnc-ticket',
        bodyJson: jsonEncode(body),
      ),
    );
    return raw is Map ? Map<String, dynamic>.from(raw) : null;
  }

  /// Fetches mobile screen status (`GET /api/v0/bots/{id}/screen`).
  Future<Map<String, dynamic>?> fetchBotScreenStatus(String botId) async {
    if (!controller.isLive) return null;
    final raw = jsonDecode(
      await ffi.apiRequest(
        method: 'GET',
        apiPath: '/api/v0/bots/${Uri.encodeComponent(botId)}/screen',
      ),
    );
    return raw is Map ? Map<String, dynamic>.from(raw) : null;
  }

  /// Fetches one live screen frame as raw PNG/JPEG bytes (`GET /api/v0/bots/{id}/screen/frame`).
  Future<Uint8List?> fetchBotScreenFrame(String botId) async {
    if (!controller.isLive) return null;
    final bytes = await ffi.apiGetBytes(
      apiPath: '/api/v0/bots/${Uri.encodeComponent(botId)}/screen/frame',
    );
    if (bytes.isEmpty) return null;
    return Uint8List.fromList(bytes);
  }

  /// Acquires or releases the human control lease (`POST /api/v0/bots/{id}/screen/takeover`).
  Future<int?> setScreenTakeover(
    String botId, {
    required bool active,
    required String controlId,
    int? generation,
    bool force = false,
  }) async {
    if (!controller.isLive) return active ? (generation ?? 1) : null;
    final body = <String, Object?>{
      'active': active,
      'controlId': controlId,
      if (generation != null) 'generation': generation,
      if (force) 'force': true,
    };
    final raw = jsonDecode(
      await ffi.apiRequest(
        method: 'POST',
        apiPath: '/api/v0/bots/${Uri.encodeComponent(botId)}/screen/takeover',
        bodyJson: jsonEncode(body),
      ),
    );
    if (raw is Map && raw['controlSession'] is Map) {
      return ((raw['controlSession'] as Map)['generation'] as num?)?.toInt();
    }
    if (raw is Map && raw['controlGeneration'] is num) {
      return (raw['controlGeneration'] as num).toInt();
    }
    return generation;
  }

  /// Sends a human graphical input action while holding takeover lease (`POST /api/v0/bots/{id}/screen/actions`).
  Future<void> sendBotScreenAction(
    String botId, {
    required String action,
    required String controlId,
    required int generation,
    int? x,
    int? y,
    String? text,
    String? key,
  }) async {
    if (!controller.isLive) return;
    final body = <String, Object?>{
      'action': action,
      'controlId': controlId,
      'generation': generation,
      if (x != null) 'x': x,
      if (y != null) 'y': y,
      if (text != null) 'text': text,
      if (key != null) 'key': key,
    };
    await ffi.apiRequest(
      method: 'POST',
      apiPath: '/api/v0/bots/${Uri.encodeComponent(botId)}/screen/actions',
      bodyJson: jsonEncode(body),
    );
  }

  /// Copies from or pastes to the cloud computer clipboard (`POST /api/v0/bots/{id}/screen/clipboard`).
  Future<String?> botScreenClipboard(
    String botId, {
    required String operation,
    required String controlId,
    required int generation,
    String? text,
  }) async {
    if (!controller.isLive) return text;
    final body = <String, Object?>{
      'operation': operation,
      'controlId': controlId,
      'generation': generation,
      if (text != null) 'text': text,
    };
    final raw = jsonDecode(
      await ffi.apiRequest(
        method: 'POST',
        apiPath: '/api/v0/bots/${Uri.encodeComponent(botId)}/screen/clipboard',
        bodyJson: jsonEncode(body),
      ),
    );
    if (raw is Map && raw['text'] is String) {
      return raw['text'] as String;
    }
    return null;
  }

  /// Loads live message history (`GET /api/v0/channels/{id}/history`) into [AppController].
  Future<void> loadChannelHistory(String channelId) async {
    _activeChannelId = channelId;
    if (!controller.isLive) return;
    unawaited(pushAndShare.updatePresence(
      clientId: _installationId,
      active: true,
      activeChannelId: channelId,
    ));
    try {
      final raw = await apiRequest(
        method: 'GET',
        apiPath: '/api/v0/channels/$channelId/history?limit=100',
      );
      final messages = parseChannelHistoryJson(channelId, raw);
      controller.applyMessages(channelId, messages);
      ChatMessage? latestVisible;
      for (var i = messages.length - 1; i >= 0; i--) {
        if (!isA2AMessage(messages[i])) {
          latestVisible = messages[i];
          break;
        }
      }
      if (latestVisible != null) {
        final preview = _messagePreviewText(latestVisible);
        final createdAt = _nonEmptyString(latestVisible.data['createdAt']);
        controller.updateConversationActivity(
          channelId,
          lastMessage: preview != null ? LocalizedText.same(preview) : null,
          timeLabel: createdAt != null ? _formatIsoShort(createdAt) : null,
        );
      }
      unawaited(_prefetchMessageImages(messages));
    } catch (err) {
      final detail = err is ffi_err.MobileError
          ? 'code=${err.code} status=${err.httpStatus} msg=${err.userMessageEn} ctx=${err.diagnosticContext}'
          : err.toString();
      debugPrint('[LiveBackendService] loadChannelHistory($channelId) failed: $detail');
    }
  }

  static const MethodChannel _mediaThumbnailChannel = MethodChannel('com.botseat.mobile/media_thumbnail');

  /// Cache key in [AppController.assetBytesFor] for an extracted video thumbnail frame.
  static String videoThumbnailCacheKey(String cacheKey) => 'vthumb:$cacheKey';

  /// Fetches an authenticated binary asset once (e.g. `/api/v0/assets/{sha256}`)
  /// and caches it in [AppController] so images render immediately on rebuilds.
  Future<Uint8List?> fetchAssetBytes({required String cacheKey, required String apiPath}) async {
    final cached = controller.assetBytesFor(cacheKey);
    if (cached != null) return cached;
    if (!controller.isLive || cacheKey.isEmpty || apiPath.isEmpty || _assetFailed.contains(cacheKey)) {
      return null;
    }
    return _assetInFlight.putIfAbsent(cacheKey, () => _downloadAsset(cacheKey, apiPath));
  }

  /// Downloads an authenticated video asset and extracts a scaled JPEG frame
  /// thumbnail via the native platform channel, caching the result in [AppController].
  Future<Uint8List?> fetchVideoThumbnailBytes({
    required String cacheKey,
    required String apiPath,
    String? fileExtension,
  }) async {
    final thumbKey = videoThumbnailCacheKey(cacheKey);
    final cached = controller.assetBytesFor(thumbKey);
    if (cached != null) return cached;
    if (!controller.isLive || cacheKey.isEmpty || apiPath.isEmpty || _assetFailed.contains(thumbKey)) {
      return null;
    }
    return _assetInFlight.putIfAbsent(
      thumbKey,
      () => _downloadVideoThumbnail(thumbKey: thumbKey, apiPath: apiPath, fileExtension: fileExtension),
    );
  }

  Future<Uint8List?> _downloadVideoThumbnail({
    required String thumbKey,
    required String apiPath,
    String? fileExtension,
  }) async {
    try {
      final raw = await ffi.apiGetBytes(apiPath: apiPath);
      if (raw.isEmpty) {
        _assetFailed.add(thumbKey);
        return null;
      }
      final thumb = await _mediaThumbnailChannel.invokeMethod<Uint8List>(
        'extractVideoFrame',
        <String, Object?>{
          'bytes': Uint8List.fromList(raw),
          'maxDim': 480,
          'ext': (fileExtension ?? 'mp4').toLowerCase(),
        },
      );
      if (thumb != null && thumb.isNotEmpty) {
        controller.putAssetBytes(thumbKey, thumb);
        return thumb;
      }
      _assetFailed.add(thumbKey);
      return null;
    } on MissingPluginException {
      _assetFailed.add(thumbKey);
      return null;
    } catch (err) {
      _assetFailed.add(thumbKey);
      debugPrint('[LiveBackendService] video thumbnail ($apiPath) failed: $err');
      return null;
    } finally {
      _assetInFlight.remove(thumbKey);
    }
  }

  Future<Uint8List?> _downloadAsset(String cacheKey, String apiPath) async {
    try {
      final raw = await ffi.apiGetBytes(apiPath: apiPath);
      if (raw.isNotEmpty) {
        final bytes = Uint8List.fromList(raw);
        controller.putAssetBytes(cacheKey, bytes);
        return bytes;
      }
      _assetFailed.add(cacheKey);
      return null;
    } catch (err) {
      _assetFailed.add(cacheKey);
      debugPrint('[LiveBackendService] asset fetch ($apiPath) failed: $err');
      return null;
    } finally {
      _assetInFlight.remove(cacheKey);
    }
  }

  Future<Uint8List?> openDocumentAsset(({String cacheKey, String apiPath}) asset) {
    // An explicit open may retry a previously failed background request.
    _assetFailed.remove(asset.cacheKey);
    return fetchAssetBytes(cacheKey: asset.cacheKey, apiPath: asset.apiPath);
  }

  bool isAssetFailed(String cacheKey) => _assetFailed.contains(cacheKey);

  Future<void> _prefetchMessageImages(List<ChatMessage> messages) async {
    for (final msg in messages) {
      final rawAtts = msg.data['attachments'];
      if (rawAtts is! List) continue;
      for (final raw in rawAtts.whereType<Map>()) {
        final name = (raw['name'] ?? '').toString();
        final mime = (raw['mimeType'] ?? '').toString().toLowerCase();
        final isImage = mime.startsWith('image/') ||
            RegExp(r'\.(png|jpe?g|gif|webp|bmp|avif|heic|tiff?)$', caseSensitive: false).hasMatch(name);
        if (!isImage) continue;
        final sha = raw['sha256']?.toString() ?? '';
        final url = raw['url']?.toString() ?? '';
        final key = sha.isNotEmpty ? sha : url;
        final path = sha.isNotEmpty ? '/api/v0/assets/$sha' : url;
        if (key.isEmpty || path.isEmpty) continue;
        if (controller.assetBytesFor(key) != null || _assetFailed.contains(key)) continue;
        unawaited(fetchAssetBytes(cacheKey: key, apiPath: path));
      }
    }
  }

  static final RegExp _assetRefRe = RegExp(r'^asset:([a-fA-F0-9]{64})$');

  static List<Map<String, Object?>> _normalizeAttachments(Object? raw) {
    if (raw is! List) return const <Map<String, Object?>>[];
    final out = <Map<String, Object?>>[];
    for (var i = 0; i < raw.length; i++) {
      final entry = raw[i];
      if (entry is! Map) continue;
      final ref = entry['assetRef'] ?? entry['asset_ref'];
      String? sha256;
      for (final candidate in <Object?>[entry['sha256'], entry['assetSha256'], entry['asset_sha256']]) {
        if (candidate is String && candidate.trim().isNotEmpty) {
          sha256 = candidate.trim();
          break;
        }
      }
      if (sha256 == null && ref is String) {
        sha256 = _assetRefRe.firstMatch(ref.trim())?.group(1);
      }
      final name = (entry['name'] ?? entry['fileName'] ?? entry['file_name'] ?? 'attachment').toString();
      final mimeType = (entry['mimeType'] ?? entry['mime_type'] ?? 'application/octet-stream').toString();
      final rawSize = entry['byteSize'] ?? entry['byte_size'] ?? entry['size'];
      final byteSize = rawSize is num ? rawSize.toInt() : int.tryParse(rawSize?.toString() ?? '') ?? 0;
      final url = entry['url'] is String && (entry['url'] as String).isNotEmpty
          ? entry['url'] as String
          : (sha256 != null ? '/api/v0/assets/$sha256' : null);
      final id = (entry['id'] ?? sha256 ?? '$name-$i').toString();
      out.add(<String, Object?>{
        'id': id,
        'name': name,
        'mimeType': mimeType,
        'byteSize': byteSize,
        if (sha256 != null) 'sha256': sha256,
        if (url != null) 'url': url,
      });
    }
    return out;
  }

  static Map<String, Object?>? _normalizeReplyTo(Object? raw, Map<String, dynamic> metadata) {
    final src = raw ?? metadata['replyTo'] ?? metadata['reply_to'];
    if (src is Map) {
      final id = (src['id'] ?? src['messageId'] ?? src['message_id'] ?? '').toString();
      final senderName = (src['senderName'] ?? src['sender_name'] ?? src['author'] ?? '').toString();
      final excerpt = (src['excerpt'] ?? src['content'] ?? src['text'] ?? '').toString();
      if (id.isNotEmpty || excerpt.isNotEmpty) {
        return <String, Object?>{
          if (id.isNotEmpty) 'id': id,
          if (senderName.isNotEmpty) 'senderName': senderName,
          if (excerpt.isNotEmpty) 'excerpt': excerpt,
        };
      }
    }
    return null;
  }

  static Map<String, Object?>? _normalizeAgentPeer(Object? raw) {
    if (raw is! Map) return null;
    final id = _nonEmptyString(raw['id'] ?? raw['botId'] ?? raw['bot_id']);
    final name = _nonEmptyString(raw['name']);
    final kind = _nonEmptyString(raw['kind']);
    if (id == null && name == null) return null;
    return <String, Object?>{
      if (id != null) 'id': id,
      if (name != null) 'name': name,
      if (kind != null) 'kind': kind,
    };
  }

  static bool _isRawA2aItem(Map<String, dynamic> item) {
    final meta = item['metadata'];
    if (meta is Map) {
      final from = meta['fromAgent'] ?? meta['from_agent'];
      final to = meta['toAgent'] ?? meta['to_agent'];
      if ((from != null && from != false) || (to != null && to != false)) return true;
    }
    return (item['conversation_source'] ?? item['conversationSource'])?.toString() == 'a2a';
  }

  static String _rawA2aChannelId(Map<String, dynamic> item) {
    final meta = item['metadata'];
    if (meta is Map) {
      return _nonEmptyString(meta['a2aChannelId'] ?? meta['a2a_channel_id']) ?? '';
    }
    return '';
  }

  /// Parses `GET /api/v0/channels/{id}/history` JSON (handling both Rust
  /// `ChannelMessage` snake_case fields like `sender_kind` / `created_at` /
  /// `sender_bot_id` and camelCase variants) into ordered [ChatMessage] items.
  @visibleForTesting
  static List<ChatMessage> parseChannelHistoryJson(String channelId, String rawJson) {
    final parsed = jsonDecode(rawJson);
    final list = parsed is Map<String, dynamic>
        ? (parsed['messages'] as List? ?? const <dynamic>[])
        : (parsed is List ? parsed : const <dynamic>[]);
    final rawItems = list.whereType<Map<String, dynamic>>().toList();
    final hasA2a = rawItems.any(_isRawA2aItem);
    final indexed = <(int, Map<String, dynamic>)>[
      for (var i = 0; i < rawItems.length; i++) (i, rawItems[i]),
    ];
    if (hasA2a) {
      // Projected A2A (`agent_dm`) messages carry their own channel sequence
      // independent of the `bot_dm` sequence, so order chronologically by timestamp
      // to preserve the interleaved server timeline.
      indexed.sort((a, b) {
        final dtA = DateTime.tryParse((a.$2['createdAt'] ?? a.$2['created_at'] ?? '').toString());
        final dtB = DateTime.tryParse((b.$2['createdAt'] ?? b.$2['created_at'] ?? '').toString());
        if (dtA != null && dtB != null) {
          final cmp = dtA.compareTo(dtB);
          if (cmp != 0) return cmp;
        }
        final a2aA = _isRawA2aItem(a.$2) ? 1 : 0;
        final a2aB = _isRawA2aItem(b.$2) ? 1 : 0;
        if (a2aA != a2aB) return a2aA.compareTo(a2aB);
        final chanCmp = _rawA2aChannelId(a.$2).compareTo(_rawA2aChannelId(b.$2));
        if (chanCmp != 0) return chanCmp;
        final sa = int.tryParse((a.$2['sequence'] ?? '').toString());
        final sb = int.tryParse((b.$2['sequence'] ?? '').toString());
        if (sa != null && sb != null && sa != sb) return sa.compareTo(sb);
        return a.$1.compareTo(b.$1);
      });
    } else {
      indexed.sort((a, b) {
        final sa = int.tryParse((a.$2['sequence'] ?? '').toString());
        final sb = int.tryParse((b.$2['sequence'] ?? '').toString());
        if (sa != null && sb != null && sa != sb) return sa.compareTo(sb);
        final ta = (a.$2['createdAt'] ?? a.$2['created_at'] ?? '').toString();
        final tb = (b.$2['createdAt'] ?? b.$2['created_at'] ?? '').toString();
        final tc = ta.compareTo(tb);
        if (tc != 0) return tc;
        return a.$1.compareTo(b.$1);
      });
    }
    final mapped = <ChatMessage>[];
    for (final (_, item) in indexed) {
      final id = (item['id'] ?? '').toString();
      final content = (item['content'] ?? item['text'] ?? '').toString();
      final senderType = (item['senderKind'] ??
              item['sender_kind'] ??
              item['senderType'] ??
              item['sender_type'] ??
              item['role'] ??
              'assistant')
          .toString()
          .trim()
          .toLowerCase();
      final role = switch (senderType) {
        'user' || 'human' => ChatRole.user,
        'tool' => ChatRole.tool,
        'system' => ChatRole.system,
        _ => ChatRole.assistant,
      };
      final metadata =
          item['metadata'] is Map ? Map<String, dynamic>.from(item['metadata'] as Map) : const <String, dynamic>{};
      final presentation = item['presentation'] ?? metadata['presentation'];
      final attachments = _normalizeAttachments(item['attachments'] ?? metadata['attachments']);
      final replyTo = _normalizeReplyTo(item['replyTo'] ?? item['reply_to'], metadata);
      final createdAt = item['createdAt'] ?? item['created_at'];
      final senderBotId = item['senderBotId'] ?? item['sender_bot_id'];
      final senderName = _nonEmptyString(item['senderName'] ?? item['sender_name']);
      final fromAgent = _normalizeAgentPeer(metadata['fromAgent'] ?? metadata['from_agent']);
      final toAgent = _normalizeAgentPeer(metadata['toAgent'] ?? metadata['to_agent']);
      final a2aChannelId = _nonEmptyString(metadata['a2aChannelId'] ?? metadata['a2a_channel_id']);
      final metaType = _nonEmptyString(metadata['type'] ?? metadata['cardType'] ?? metadata['card_type']);
      final cardKind = _nonEmptyString(metadata['cardKind'] ?? metadata['card_kind']);
      final isWebhookSecretCard = metaType == 'routine-webhook-secret' || cardKind == 'routine_webhook_secret';
      final data = <String, Object?>{
        if (presentation is Map) 'presentation': Map<String, dynamic>.from(presentation),
        if (attachments.isNotEmpty) 'attachments': attachments,
        if (replyTo != null) 'replyTo': replyTo,
        if (createdAt != null) 'createdAt': createdAt.toString(),
        if (senderBotId != null) 'senderBotId': senderBotId.toString(),
        if (senderName != null) 'senderName': senderName,
        if (fromAgent != null) 'fromAgent': fromAgent,
        if (toAgent != null) 'toAgent': toAgent,
        if (a2aChannelId != null) 'a2aChannelId': a2aChannelId,
        if (isWebhookSecretCard) ...<String, Object?>{
          'card': RichCardType.webhookSecretApproval,
          'approvalId': _nonEmptyString(metadata['approvalId'] ?? metadata['approval_id']) ?? '',
          'routineId': _nonEmptyString(metadata['routineId'] ?? metadata['routine_id']) ?? '',
          'routineName': _nonEmptyString(metadata['routineName'] ?? metadata['routine_name']) ?? '',
          'callbackUrl': _nonEmptyString(metadata['callbackUrl'] ?? metadata['callback_url']) ?? '',
          'reason': _nonEmptyString(metadata['reason']) ?? '',
          'cardState': _nonEmptyString(metadata['cardState'] ?? metadata['card_state']) ?? 'pending',
        },
      };
      if (id.isEmpty && content.isEmpty && data.isEmpty) continue;
      mapped.add(
        ChatMessage(
          id: id.isEmpty ? 'srv-${mapped.length}' : id,
          conversationId: channelId,
          role: role,
          kind: role == ChatRole.tool ? ChatBlockKind.toolSummary : ChatBlockKind.text,
          text: LocalizedText.same(content),
          data: data,
        ),
      );
    }
    return mapped;
  }

  void clearActiveChannel(String channelId) {
    if (_activeChannelId == channelId) {
      _activeChannelId = null;
      if (controller.isLive) {
        unawaited(pushAndShare.updatePresence(
          clientId: _installationId,
          active: true,
          activeChannelId: null,
        ));
      }
    }
  }

  /// Uploads a local file/photo via `POST /api/v0/assets` (Mode A JSON Base64 envelope)
  /// and returns its content-addressed SHA-256 metadata.
  Future<({String sha256, String fileName, String mimeType, int byteSize})> uploadAsset({
    required String fileName,
    required String mimeType,
    required Uint8List bytes,
  }) async {
    final raw = await ffi.apiRequest(
      method: 'POST',
      apiPath: '/api/v0/assets',
      bodyJson: jsonEncode(<String, Object?>{
        'fileName': fileName,
        'mimeType': mimeType.isEmpty ? 'application/octet-stream' : mimeType,
        'bytesBase64': base64Encode(bytes),
      }),
    );
    final decoded = jsonDecode(raw);
    if (decoded is! Map) {
      throw StateError('Invalid asset upload response');
    }
    final sha = (decoded['sha256'] ?? '').toString().trim();
    if (sha.isEmpty) {
      throw StateError('Asset upload response missing sha256');
    }
    final resolvedName = (decoded['fileName'] ?? decoded['file_name'] ?? fileName).toString();
    final resolvedMime = (decoded['mimeType'] ?? decoded['mime_type'] ?? mimeType).toString();
    final resolvedSize = (decoded['byteSize'] ?? decoded['byte_size'] as num?) is num
        ? ((decoded['byteSize'] ?? decoded['byte_size']) as num).toInt()
        : bytes.length;
    if (resolvedMime.toLowerCase().startsWith('image/')) {
      controller.putAssetBytes(sha, bytes);
    }
    return (
      sha256: sha,
      fileName: resolvedName,
      mimeType: resolvedMime,
      byteSize: resolvedSize,
    );
  }

  /// Checks whether speech-to-text transcription is enabled on the backend
  /// (`GET /api/v0/server-settings/transcription`), matching desktop `ChatView`.
  Future<bool> fetchTranscriptionAvailable() async {
    if (!controller.isLive || controller.enterpriseFailClosed) return false;
    try {
      final raw = await ffi.apiRequest(method: 'GET', apiPath: '/api/v0/server-settings/transcription');
      final decoded = jsonDecode(raw);
      if (decoded is! Map) return false;
      return decoded['configured'] == true || decoded['enabled'] == true;
    } catch (err) {
      debugPrint('[LiveBackendService] fetchTranscriptionAvailable failed: $err');
      return false;
    }
  }

  /// Transcribes recorded audio bytes via `POST /api/v0/transcriptions`.
  Future<String> transcribeAudio({
    required Uint8List bytes,
    String mimeType = 'audio/wav',
    AppLocale locale = AppLocale.zh,
  }) async {
    try {
      final raw = await ffi.apiUploadBytes(
        method: 'POST',
        apiPath: '/api/v0/transcriptions',
        contentType: mimeType.isEmpty ? 'audio/wav' : mimeType,
        body: bytes,
      );
      final decoded = jsonDecode(raw);
      final text = decoded is Map ? (decoded['text'] ?? '').toString().trim() : '';
      if (text.isEmpty) {
        throw StateError(
          locale == AppLocale.zh ? '未检测到有效语音内容' : 'No speech detected in audio recording',
        );
      }
      return text;
    } on ffi_err.MobileError catch (err) {
      final msg = switch (err.code) {
        'transcription_not_configured' =>
          locale == AppLocale.zh ? '服务端尚未启用语音转文字，请先在语音设置中配置' : 'Speech-to-text is not configured on the server',
        'no_speech' => locale == AppLocale.zh ? '未检测到有效语音内容' : 'No speech detected in recording',
        'transcription_busy' => locale == AppLocale.zh ? '语音转写繁忙，请稍后重试' : 'Transcription is busy, please retry',
        'audio_too_large' => locale == AppLocale.zh ? '录音文件过大，请缩短录音时长' : 'Audio recording exceeds size limit',
        'transcription_timeout' => locale == AppLocale.zh ? '语音转写超时，请重试' : 'Transcription timed out, please retry',
        _ => (locale == AppLocale.zh ? err.userMessageZh : err.userMessageEn).trim().isNotEmpty
            ? (locale == AppLocale.zh ? err.userMessageZh : err.userMessageEn)
            : err.toString(),
      };
      throw StateError(msg);
    }
  }

  /// Fetches real connected cloud storage drives for the composer `+` menu
  /// (`GET /api/v0/plugins/composer`), matching desktop `ChatView.tsx`.
  Future<List<ComposerStorageConnection>> fetchComposerStorageConnections({String? botId}) async {
    if (!controller.isLive) return const <ComposerStorageConnection>[];
    final suffix = (botId != null && botId.isNotEmpty) ? '?botId=${Uri.encodeQueryComponent(botId)}' : '';
    final raw = await ffi.apiRequest(method: 'GET', apiPath: '/api/v0/plugins/composer$suffix');
    final decoded = jsonDecode(raw);
    if (decoded is! Map) return const <ComposerStorageConnection>[];
    final list = (decoded['storageConnections'] as List? ?? const <dynamic>[]).whereType<Map>();
    final out = <ComposerStorageConnection>[];
    for (final item in list) {
      final connectionId = (item['connectionId'] ?? '').toString().trim();
      final pluginKey = (item['pluginKey'] ?? '').toString().trim();
      if (connectionId.isEmpty || pluginKey.isEmpty) continue;
      final rawName = item['pluginName'];
      final LocalizedText pluginName;
      if (rawName is Map) {
        final zh = (rawName['zhCn'] ?? rawName['zh'] ?? rawName['en'] ?? pluginKey).toString();
        final en = (rawName['en'] ?? rawName['zhCn'] ?? rawName['zh'] ?? pluginKey).toString();
        pluginName = LocalizedText(zh, en);
      } else if (rawName is String && rawName.trim().isNotEmpty) {
        pluginName = LocalizedText.same(rawName.trim());
      } else {
        pluginName = LocalizedText.same(pluginKey);
      }
      final capsRaw = item['capabilities'] is Map ? item['capabilities'] as Map : const <dynamic, dynamic>{};
      out.add(
        ComposerStorageConnection(
          connectionId: connectionId,
          pluginKey: pluginKey,
          pluginName: pluginName,
          accountLabel: item['accountLabel']?.toString(),
          providerKind: item['providerKind']?.toString(),
          capabilities: ComposerStorageCapabilities(
            search: capsRaw['search'] == true,
            multiRoot: capsRaw['multiRoot'] == true,
            thumbnails: capsRaw['thumbnails'] == true,
            exportableDocs: capsRaw['exportableDocs'] == true,
          ),
        ),
      );
    }
    return out;
  }

  /// Lists storage roots for a connected cloud storage plugin
  /// (`GET /api/v0/plugin-connections/{id}/storage/roots`).
  Future<List<StorageRootItem>> listStorageRoots(String connectionId) async {
    if (!controller.isLive) return const <StorageRootItem>[];
    final raw = await ffi.apiRequest(
      method: 'GET',
      apiPath: '/api/v0/plugin-connections/${Uri.encodeComponent(connectionId)}/storage/roots',
    );
    final decoded = jsonDecode(raw);
    final list = decoded is Map
        ? (decoded['roots'] as List? ?? const <dynamic>[])
        : (decoded is List ? decoded : const <dynamic>[]);
    final out = <StorageRootItem>[];
    for (final item in list.whereType<Map>()) {
      final id = (item['id'] ?? '').toString();
      if (id.isEmpty) continue;
      final name = (item['name'] ?? id).toString();
      out.add(StorageRootItem(id: id, name: name, kind: item['kind']?.toString()));
    }
    return out;
  }

  /// Lists entries (folders & files) for a connected cloud storage plugin
  /// (`GET /api/v0/plugin-connections/{id}/storage/entries`).
  Future<StorageListPage> listStorageEntries(
    String connectionId, {
    String? rootId,
    String? parentId,
    String? cursor,
    String? query,
    int limit = 100,
  }) async {
    if (!controller.isLive) {
      return StorageListPage(rootId: rootId ?? 'root', parentId: parentId ?? '/', entries: const <StorageEntryItem>[]);
    }
    final params = <String, String>{'limit': '$limit'};
    if (rootId != null && rootId.isNotEmpty) params['rootId'] = rootId;
    if (parentId != null && parentId.isNotEmpty) params['parentId'] = parentId;
    if (cursor != null && cursor.isNotEmpty) params['cursor'] = cursor;
    if (query != null && query.trim().isNotEmpty) params['query'] = query.trim();
    final qs = Uri(queryParameters: params).query;
    final raw = await ffi.apiRequest(
      method: 'GET',
      apiPath: '/api/v0/plugin-connections/${Uri.encodeComponent(connectionId)}/storage/entries?$qs',
    );
    final decoded = jsonDecode(raw);
    if (decoded is! Map) {
      return StorageListPage(rootId: rootId ?? 'root', parentId: parentId ?? '/', entries: const <StorageEntryItem>[]);
    }
    final resolvedRoot = (decoded['rootId'] ?? decoded['root_id'] ?? rootId ?? 'root').toString();
    final resolvedParent = (decoded['parentId'] ?? decoded['parent_id'] ?? parentId ?? '/').toString();
    final rawEntries = (decoded['entries'] as List? ?? const <dynamic>[]).whereType<Map>();
    final entries = <StorageEntryItem>[];
    for (final e in rawEntries) {
      final id = (e['id'] ?? '').toString();
      if (id.isEmpty) continue;
      final isDir = e['isDir'] == true || e['is_dir'] == true || e['kind'] == 'folder' || e['kind'] == 'dir';
      final rawSize = e['byteSize'] ?? e['byte_size'] ?? e['size'];
      final byteSize = rawSize is num ? rawSize.toInt() : int.tryParse(rawSize?.toString() ?? '');
      final rawExports = (e['exportFormats'] ?? e['export_formats'] as List? ?? const <dynamic>[]);
      final exportFormats = <StorageExportFormat>[
        if (rawExports is List)
          for (final f in rawExports.whereType<Map>())
            if ((f['mimeType'] ?? f['mime_type']) != null)
              StorageExportFormat(
                mimeType: (f['mimeType'] ?? f['mime_type']).toString(),
                label: (f['label'] ?? f['extension'] ?? f['mimeType'] ?? '').toString(),
                extension: f['extension']?.toString(),
              ),
      ];
      entries.add(
        StorageEntryItem(
          id: id,
          rootId: (e['rootId'] ?? e['root_id'] ?? resolvedRoot).toString(),
          name: (e['name'] ?? id).toString(),
          isDir: isDir,
          path: e['path']?.toString(),
          mimeType: (e['mimeType'] ?? e['mime_type'])?.toString(),
          byteSize: byteSize,
          modifiedAt: (e['modifiedAt'] ?? e['modified_at'])?.toString(),
          exportFormats: exportFormats,
        ),
      );
    }
    final nextCursor = (decoded['nextCursor'] ?? decoded['next_cursor'])?.toString();
    final hasMore =
        decoded['hasMore'] == true || decoded['has_more'] == true || (nextCursor != null && nextCursor.isNotEmpty);
    return StorageListPage(
      rootId: resolvedRoot,
      parentId: resolvedParent,
      entries: entries,
      nextCursor: (nextCursor != null && nextCursor.isNotEmpty) ? nextCursor : null,
      hasMore: hasMore,
    );
  }

  /// Imports selected remote cloud drive files into the server's `AssetStore`
  /// (`POST /api/v0/plugin-connections/{id}/storage/import`), returning pre-uploaded attachments.
  Future<StorageImportBatchOutcome> importStorageFiles(
    String connectionId,
    List<StorageImportRequestItem> items, {
    required String sourceLabel,
  }) async {
    if (!controller.isLive || items.isEmpty) {
      return const StorageImportBatchOutcome(succeeded: <ComposerAttachment>[]);
    }
    try {
      final raw = await ffi.apiRequest(
        method: 'POST',
        apiPath: '/api/v0/plugin-connections/${Uri.encodeComponent(connectionId)}/storage/import',
        bodyJson: jsonEncode(<String, Object?>{
          'items': items.map((i) => i.toJson()).toList(),
        }),
      );
      final decoded = jsonDecode(raw);
      final results = decoded is Map
          ? (decoded['results'] as List? ?? const <dynamic>[]).whereType<Map>()
          : const Iterable<Map>.empty();
      final byClientId = <String, StorageImportRequestItem>{
        for (final it in items) it.clientItemId: it,
      };
      final succeeded = <ComposerAttachment>[];
      final failed = <StorageImportFailure>[];
      for (final r in results) {
        final cid = (r['clientItemId'] ?? r['client_item_id'] ?? '').toString();
        final req = byClientId[cid];
        final ok = r['ok'] == true;
        final asset = r['asset'];
        if (ok && asset is Map) {
          final sha = (asset['sha256'] ?? '').toString();
          final fileName = (asset['fileName'] ?? asset['file_name'] ?? req?.name ?? 'file').toString();
          final mimeType = (asset['mimeType'] ?? asset['mime_type'] ?? 'application/octet-stream').toString();
          final rawSize = asset['byteSize'] ?? asset['byte_size'];
          final byteSize = rawSize is num ? rawSize.toInt() : 0;
          succeeded.add(
            ComposerAttachment(
              id: ChatMediaHooks.nextId('cloud'),
              name: fileName,
              kind: ComposerAttachmentKind.cloud,
              mimeType: mimeType,
              byteSize: byteSize,
              sha256: sha.isNotEmpty ? sha : null,
              sizeLabel: formatAttachmentSize(byteSize),
              source: sourceLabel,
            ),
          );
        } else if (req != null) {
          final errMap = r['error'] is Map ? r['error'] as Map : const <dynamic, dynamic>{};
          final errMsg = (errMap['message'] ?? errMap['code'] ?? 'Import failed').toString();
          failed.add(StorageImportFailure(request: req, error: errMsg));
        }
      }
      return StorageImportBatchOutcome(succeeded: succeeded, failed: failed);
    } on ffi_err.MobileError catch (err) {
      if (err.httpStatus == 424 || err.code == 'storage_auth_expired') {
        return const StorageImportBatchOutcome(
          succeeded: <ComposerAttachment>[],
          authExpired: true,
        );
      }
      rethrow;
    }
  }

  /// Sends a user message via Rust Core's durable UUIDv7 outbox & immediate POST,
  /// uploading any local binary attachments to `POST /api/v0/assets` first.
  Future<ffi_types.OutboxMessageEntry?> sendLiveMessage({
    required String channelId,
    required String text,
    List<ComposerAttachment> attachments = const <ComposerAttachment>[],
    List<ffi_types.LocalAttachmentRef> attachmentRefs = const <ffi_types.LocalAttachmentRef>[],
    String? replyToMessageId,
    Map<String, Object?>? replyTo,
    bool offlineOnly = false,
    bool rethrowOnError = false,
  }) async {
    final trimmed = text.trim();
    if (trimmed.isEmpty && attachments.isEmpty && attachmentRefs.isEmpty) return null;

    final resolvedRefs = <ffi_types.LocalAttachmentRef>[...attachmentRefs];
    final optimisticAttachments = <Map<String, Object?>>[];

    try {
      for (final att in attachments) {
        String? sha = att.sha256;
        String fileName = att.name;
        String mimeType = att.mimeType;
        int byteSize = att.byteSize;

        if ((sha == null || sha.isEmpty) && att.bytes != null && att.bytes!.isNotEmpty && !offlineOnly) {
          final uploaded = await uploadAsset(
            fileName: att.name,
            mimeType: att.mimeType,
            bytes: att.bytes!,
          );
          sha = uploaded.sha256;
          fileName = uploaded.fileName;
          mimeType = uploaded.mimeType;
          byteSize = uploaded.byteSize;
        }

        if (sha != null && sha.isNotEmpty) {
          resolvedRefs.add(
            ffi_types.LocalAttachmentRef(
              sha256: sha,
              fileName: fileName,
              mimeType: mimeType,
              byteSize: byteSize,
            ),
          );
        }
        optimisticAttachments.add(<String, Object?>{
          'id': att.id,
          'name': fileName,
          'mimeType': mimeType,
          'byteSize': byteSize,
          if (sha != null && sha.isNotEmpty) 'sha256': sha,
          if (sha != null && sha.isNotEmpty) 'url': '/api/v0/assets/$sha',
          if (att.bytes != null) 'bytes': att.bytes,
          if (att.source != null) 'source': att.source,
        });
      }

      controller.sendMessage(
        channelId,
        trimmed,
        attachments: optimisticAttachments,
        replyTo: replyTo,
      );

      final entry = await ffi.sendMessageOptimistic(
        req: ffi_types.SendMessageRequest(
          channelId: channelId,
          content: trimmed,
          attachmentRefs: resolvedRefs,
          replyToMessageId: replyToMessageId,
        ),
        attemptImmediateSend: !offlineOnly,
      );
      await syncOutboxFromCore();
      if (!offlineOnly) {
        await loadChannelHistory(channelId);
      }
      return entry;
    } catch (err) {
      _lastError = err.toString();
      debugPrint('[LiveBackendService] sendLiveMessage failed: $err');
      await syncOutboxFromCore();
      notifyListeners();
      if (rethrowOnError) rethrow;
      return null;
    }
  }

  Future<void> stopGeneration(String channelId) async {
    if (!controller.isLive) return;
    try {
      await ffi.apiRequest(method: 'POST', apiPath: '/api/v0/channels/$channelId/round/stop');
    } catch (err) {
      debugPrint('[LiveBackendService] stopGeneration failed: $err');
    }
  }

  Future<void> markChannelRead(String channelId) async {
    controller.markConversationRead(channelId);
    _unreadByChannel.remove(channelId);
    if (!controller.isLive) return;
    final overlappedSync = _unreadSyncInFlight;
    try {
      await apiRequest(
        method: 'POST',
        apiPath: '/api/v0/channels/$channelId/read',
        bodyJson: jsonEncode(const <String, Object?>{}),
      );
      if (overlappedSync) {
        unawaited(syncChannelUnread());
      }
    } catch (err) {
      debugPrint('[LiveBackendService] markChannelRead($channelId) failed: $err');
    }
  }

  // ---------------------------------------------------------------------------
  // Bot Memory & Dream Review (`Spec 005.2`)
  // ---------------------------------------------------------------------------

  /// Loads active memories for [botId] from `GET /api/v0/bots/{id}/memories`.
  Future<List<BotMemory>> loadBotMemories(String botId) async {
    if (!controller.isLive) return controller.memoriesFor(botId);
    final raw = await ffi.apiRequest(method: 'GET', apiPath: '/api/v0/bots/$botId/memories?limit=500');
    final decoded = jsonDecode(raw);
    final list = decoded is Map
        ? (decoded['memories'] as List? ?? const <dynamic>[])
        : (decoded is List ? decoded : const <dynamic>[]);
    final mapped = <BotMemory>[];
    for (final item in list.whereType<Map>()) {
      if (item['deleted_at'] != null || item['deletedAt'] != null) continue;
      final id = (item['id'] ?? '').toString();
      final fact = (item['fact'] ?? item['content'] ?? item['text'] ?? '').toString().trim();
      if (id.isEmpty || fact.isEmpty) continue;
      final tier = (item['tier'] ?? 'profile').toString().toLowerCase();
      mapped.add(
        BotMemory(
          id: id,
          botId: botId,
          kind: _parseMemoryTier(tier),
          text: LocalizedText.same(fact),
        ),
      );
    }
    controller.applyBotMemories(botId, mapped);
    return mapped;
  }

  /// Creates a new memory fact via `POST /api/v0/bots/{id}/memories`.
  Future<void> addBotMemory(String botId, {required String fact, required MemoryKind kind}) async {
    final trimmed = fact.trim();
    if (trimmed.isEmpty) return;
    if (!controller.isLive) {
      controller.addMemory(
        BotMemory(
          id: 'mem-${DateTime.now().microsecondsSinceEpoch}',
          botId: botId,
          kind: kind,
          text: LocalizedText.same(trimmed),
        ),
      );
      return;
    }
    final tier = switch (kind) {
      MemoryKind.preference => 'profile',
      MemoryKind.fact => 'log',
      MemoryKind.rule => 'note',
    };
    await ffi.apiRequest(
      method: 'POST',
      apiPath: '/api/v0/bots/$botId/memories',
      bodyJson: jsonEncode(<String, Object?>{'fact': trimmed, 'tier': tier}),
    );
    await loadBotMemories(botId);
  }

  /// Deletes a memory fact via `DELETE /api/v0/bots/{id}/memories/{mid}`.
  Future<void> deleteBotMemory(String botId, String memoryId) async {
    if (!controller.isLive) {
      controller.removeMemory(memoryId);
      return;
    }
    await ffi.apiRequest(method: 'DELETE', apiPath: '/api/v0/bots/$botId/memories/$memoryId');
    controller.removeMemory(memoryId);
  }

  /// Loads curation config (`GET /api/v0/bots/{id}/memory-curation`) and dream
  /// journal/pending review proposals (`GET /api/v0/bots/{id}/dreams`).
  Future<LiveMemoryCurationState> loadMemoryCurationAndDreams(String botId) async {
    if (!controller.isLive) return const LiveMemoryCurationState();
    final results = await Future.wait<String>(<Future<String>>[
      ffi.apiRequest(method: 'GET', apiPath: '/api/v0/bots/$botId/memory-curation'),
      ffi.apiRequest(method: 'GET', apiPath: '/api/v0/bots/$botId/dreams?limit=10'),
    ]);

    var enabled = false;
    var applyMode = 'auto';
    String? scheduleTime;
    String? lastStatus;
    final curationRoot = jsonDecode(results[0]);
    if (curationRoot is Map) {
      final cur = curationRoot['curation'] is Map ? curationRoot['curation'] as Map : curationRoot;
      enabled = cur['enabled'] == true;
      applyMode = (cur['applyMode'] ?? cur['apply_mode'] ?? 'auto').toString().toLowerCase();
      scheduleTime = (cur['scheduleTime'] ?? cur['time'])?.toString();
      lastStatus = (cur['lastStatus'] ?? cur['last_status'])?.toString();
    }

    String? pendingDreamId;
    final proposals = <LiveDreamProposal>[];
    final recentDreams = <LiveDreamSummary>[];
    final dreamsRoot = jsonDecode(results[1]);
    final dreamsList = dreamsRoot is Map
        ? (dreamsRoot['dreams'] as List? ?? const <dynamic>[])
        : (dreamsRoot is List ? dreamsRoot : const <dynamic>[]);
    for (final raw in dreamsList.whereType<Map>()) {
      final id = (raw['id'] ?? '').toString();
      final status = (raw['status'] ?? '').toString();
      final review = raw['review']?.toString();
      final summary = raw['summary']?.toString();
      final opsRaw = (raw['operations'] as List? ?? const <dynamic>[]).whereType<Map>().toList();
      if (pendingDreamId == null && review == 'pending') {
        final pendingOps = <LiveDreamProposal>[];
        for (final op in opsRaw) {
          final opStatus = (op['status'] ?? '').toString().toLowerCase();
          if (opStatus == 'proposed' || opStatus.isEmpty) {
            final opId = (op['id'] ?? '').toString();
            final opFact = (op['fact'] ?? '').toString().trim();
            if (opId.isNotEmpty && opFact.isNotEmpty) {
              pendingOps.add(
                LiveDreamProposal(
                  id: opId,
                  action: (op['action'] ?? 'add').toString().toLowerCase(),
                  fact: opFact,
                  tier: op['tier']?.toString(),
                  reason: op['reason']?.toString(),
                ),
              );
            }
          }
        }
        if (pendingOps.isNotEmpty && id.isNotEmpty) {
          pendingDreamId = id;
          proposals.addAll(pendingOps);
        }
      }
      if (id.isNotEmpty) {
        recentDreams.add(
          LiveDreamSummary(
            id: id,
            status: status,
            review: review,
            summary: summary,
            operationCount: opsRaw.length,
            startedAt: _formatIsoShort(raw['startedAt']?.toString()),
          ),
        );
      }
    }

    return LiveMemoryCurationState(
      enabled: enabled,
      reviewMode: applyMode == 'review',
      scheduleTime: scheduleTime,
      lastStatus: lastStatus,
      pendingDreamId: pendingDreamId,
      pendingProposals: proposals,
      recentDreams: recentDreams,
    );
  }

  /// Updates curation apply mode (`auto` vs `review`) via `PATCH /api/v0/bots/{id}/memory-curation`.
  Future<void> setMemoryCurationApplyMode(String botId, {required bool reviewMode}) async {
    if (!controller.isLive) return;
    await ffi.apiRequest(
      method: 'PATCH',
      apiPath: '/api/v0/bots/$botId/memory-curation',
      bodyJson: jsonEncode(<String, Object?>{'applyMode': reviewMode ? 'review' : 'auto'}),
    );
  }

  /// Triggers a manual memory curation / dream run via `POST /api/v0/bots/{id}/memory-curation/run`.
  Future<String> runMemoryCurationNow(String botId) async {
    if (!controller.isLive) return 'queued';
    final raw = await ffi.apiRequest(method: 'POST', apiPath: '/api/v0/bots/$botId/memory-curation/run');
    final decoded = jsonDecode(raw);
    if (decoded is Map) {
      final status = (decoded['status'] ?? 'queued').toString();
      final skipReason = decoded['skipReason']?.toString();
      if (status == 'skipped' && skipReason != null && skipReason.isNotEmpty) {
        return 'skipped:$skipReason';
      }
      return status;
    }
    return 'queued';
  }

  /// Applies or discards a pending dream review via `POST /api/v0/bots/{id}/dreams/{rid}/review`.
  Future<void> reviewDream(
    String botId,
    String dreamId, {
    required String decision,
    List<String>? operationIds,
  }) async {
    if (!controller.isLive) return;
    final body = <String, Object?>{
      'decision': decision,
      if (operationIds != null) 'operationIds': operationIds,
    };
    await ffi.apiRequest(
      method: 'POST',
      apiPath: '/api/v0/bots/$botId/dreams/$dreamId/review',
      bodyJson: jsonEncode(body),
    );
    await loadBotMemories(botId);
  }

  static MemoryKind _parseMemoryTier(String tier) {
    switch (tier) {
      case 'log':
        return MemoryKind.fact;
      case 'note':
        return MemoryKind.rule;
      default:
        return MemoryKind.preference;
    }
  }

  late final ChatDraftPersistence _coreDraftPersistence = ChatDraftPersistence(
    load: loadChatDraftFromCore,
    save: saveChatDraftToCore,
  );
  final Map<String, Set<String>> _stagedDraftAttachmentIds = <String, Set<String>>{};

  Future<void> _activateDraftScope(String partitionKey) async {
    ChatDraftStore.instance.bindPersistence(_coreDraftPersistence);
    await ChatDraftStore.instance.setActiveScope(partitionKey);
  }

  static String _sanitizeDraftAttachmentId(String raw) {
    final clean = raw.replaceAll(RegExp(r'[^A-Za-z0-9_-]'), '_');
    return clean.isEmpty ? 'att_${DateTime.now().microsecondsSinceEpoch}' : clean;
  }

  Directory? _draftAttachmentsDir(String partitionKey) {
    final base = BotSeatRustLoader.dataDir;
    if (base == null || base.isEmpty || partitionKey.isEmpty) return null;
    return Directory('$base/spaces/$partitionKey/draft-attachments');
  }

  Future<void> _wipeDraftAttachmentsForPartition(String partitionKey) async {
    _stagedDraftAttachmentIds.removeWhere((k, _) => k.startsWith('$partitionKey\u0000'));
    final dir = _draftAttachmentsDir(partitionKey);
    if (dir == null) return;
    try {
      if (await dir.exists()) {
        await dir.delete(recursive: true);
      }
    } catch (_) {}
  }

  Future<void> saveChatDraftToCore(String channelId, ChatDraft draft) async {
    if (!controller.isLive || !_coreReady) return;
    final partitionKey = controller.activeSpace?.id ?? '';
    final stagedKey = '$partitionKey\u0000$channelId';
    final prevStagedIds = _stagedDraftAttachmentIds[stagedKey] ?? const <String>{};
    final nextStagedIds = <String>{};
    final attDir = _draftAttachmentsDir(partitionKey);

    try {
      final attachmentRefs = <ffi_types.LocalAttachmentRef>[];
      final attachmentMeta = <Map<String, Object?>>[];

      for (final att in draft.attachments) {
        String? stagedId;
        final bytes = att.bytes;
        if (bytes != null && bytes.isNotEmpty && attDir != null) {
          stagedId = _sanitizeDraftAttachmentId(att.id);
          nextStagedIds.add(stagedId);
          if (!await attDir.exists()) {
            await attDir.create(recursive: true);
          }
          final targetFile = File('${attDir.path}/$stagedId.bin');
          final needsWrite = !await targetFile.exists() || await targetFile.length() != bytes.length;
          if (needsWrite) {
            final tmpFile = File('${attDir.path}/$stagedId.bin.tmp');
            await tmpFile.writeAsBytes(bytes, flush: true);
            await tmpFile.rename(targetFile.path);
          }
        }
        final resolvedSize = att.byteSize > 0 ? att.byteSize : (bytes?.length ?? 0);
        attachmentRefs.add(
          ffi_types.LocalAttachmentRef(
            stagedId: stagedId,
            sha256: att.sha256,
            fileName: att.name,
            mimeType: att.mimeType,
            byteSize: resolvedSize,
          ),
        );
        attachmentMeta.add(<String, Object?>{
          'id': att.id,
          'kind': att.kind.name,
          if (att.sizeLabel != null) 'sizeLabel': att.sizeLabel,
          if (att.source != null) 'source': att.source,
          if (stagedId != null) 'stagedId': stagedId,
        });
      }

      if (attDir != null) {
        for (final staleId in prevStagedIds) {
          if (!nextStagedIds.contains(staleId)) {
            final staleFile = File('${attDir.path}/$staleId.bin');
            try {
              if (await staleFile.exists()) {
                await staleFile.delete();
              }
            } catch (_) {}
          }
        }
      }
      if (nextStagedIds.isEmpty) {
        _stagedDraftAttachmentIds.remove(stagedKey);
      } else {
        _stagedDraftAttachmentIds[stagedKey] = nextStagedIds;
      }

      final quote = draft.quote;
      final extraMap = <String, Object?>{
        if (quote != null) 'quote': quote.toJson(),
        if (attachmentMeta.isNotEmpty) 'attachments': attachmentMeta,
      };

      await ffi.saveDraft(
        channelId: channelId,
        draft: ffi_types.DraftPayload(
          text: draft.text,
          attachments: attachmentRefs,
          replyToMessageId: quote?.messageId,
          isFork: false,
          updatedAtMs: DateTime.now().millisecondsSinceEpoch,
          extraJson: extraMap.isEmpty ? null : jsonEncode(extraMap),
        ),
      );
    } catch (_) {}
  }

  Future<ChatDraft?> loadChatDraftFromCore(String channelId) async {
    if (!controller.isLive || !_coreReady) return null;
    final partitionKey = controller.activeSpace?.id ?? '';
    final stagedKey = '$partitionKey\u0000$channelId';
    final attDir = _draftAttachmentsDir(partitionKey);

    try {
      final payload = await ffi.loadDraft(channelId: channelId);
      if (payload == null) return null;
      QuotedReply? quote;
      List<Map<String, dynamic>> metaList = const <Map<String, dynamic>>[];
      final extra = payload.extraJson;
      if (extra != null && extra.isNotEmpty) {
        try {
          final decoded = jsonDecode(extra);
          if (decoded is Map) {
            if (decoded['quote'] is Map) {
              quote = QuotedReply.fromJson(Map<String, dynamic>.from(decoded['quote'] as Map));
            }
            if (decoded['attachments'] is List) {
              metaList = (decoded['attachments'] as List)
                  .whereType<Map>()
                  .map((m) => Map<String, dynamic>.from(m))
                  .toList(growable: false);
            }
          }
        } catch (_) {}
      }

      final restoredAttachments = <ComposerAttachment>[];
      final loadedStagedIds = <String>{};

      for (var i = 0; i < payload.attachments.length; i++) {
        final ref = payload.attachments[i];
        final meta = i < metaList.length ? metaList[i] : const <String, dynamic>{};
        Uint8List? bytes;
        final stagedId = ref.stagedId ?? meta['stagedId']?.toString();
        if (stagedId != null && stagedId.isNotEmpty && attDir != null) {
          final file = File('${attDir.path}/${_sanitizeDraftAttachmentId(stagedId)}.bin');
          if (await file.exists()) {
            try {
              final raw = await file.readAsBytes();
              if (raw.isNotEmpty) {
                bytes = raw;
                loadedStagedIds.add(_sanitizeDraftAttachmentId(stagedId));
              }
            } catch (_) {}
          }
        }
        final hasRemoteSha = ref.sha256 != null && ref.sha256!.isNotEmpty;
        if (bytes == null && !hasRemoteSha) {
          continue;
        }
        final kindName = meta['kind']?.toString();
        final kind = ComposerAttachmentKind.values.firstWhere(
          (k) => k.name == kindName,
          orElse: () => ref.mimeType.toLowerCase().startsWith('image/')
              ? ComposerAttachmentKind.photo
              : (hasRemoteSha ? ComposerAttachmentKind.cloud : ComposerAttachmentKind.file),
        );
        final byteSize = bytes?.length ?? ref.byteSize;
        restoredAttachments.add(
          ComposerAttachment(
            id: meta['id']?.toString() ?? stagedId ?? 'draft-att-$i',
            name: ref.fileName,
            kind: kind,
            mimeType: ref.mimeType,
            byteSize: byteSize,
            bytes: bytes,
            sha256: ref.sha256,
            sizeLabel: meta['sizeLabel']?.toString() ?? formatAttachmentSize(byteSize),
            source: meta['source']?.toString(),
          ),
        );
      }

      if (loadedStagedIds.isNotEmpty) {
        _stagedDraftAttachmentIds[stagedKey] = loadedStagedIds;
      }

      final draft = ChatDraft(
        text: payload.text,
        quote: quote,
        attachments: List<ComposerAttachment>.unmodifiable(restoredAttachments),
      );
      return draft.isEmpty ? null : draft;
    } catch (_) {
      return null;
    }
  }

  Future<void> saveDraftToCore(String channelId, String text) =>
      saveChatDraftToCore(channelId, ChatDraft(text: text));

  Future<String?> loadDraftFromCore(String channelId) async =>
      (await loadChatDraftFromCore(channelId))?.text;

  Future<void> syncOutboxFromCore() async {
    if (!_coreReady || !controller.isLive) return;
    try {
      final entries = await ffi.listOutbox();
      final pendingCount = entries.where((e) => e.status != ffi_types.OutboxStatus.reconciled).length;
      controller.updateSettings((cur) => cur.copyWith(outboxPending: pendingCount));

      final outbox = ui_outbox.OutboxStore.instance;
      outbox.transport = (item) async {
        try {
          final updated = await ffi.retryOutboxItem(clientId: item.clientId);
          return updated.status == ffi_types.OutboxStatus.reconciled;
        } catch (_) {
          return false;
        }
      };
      for (final existing in List<ui_outbox.OutboxItem>.of(outbox.items)) {
        if (!entries.any((e) => e.clientId == existing.clientId && e.status != ffi_types.OutboxStatus.reconciled)) {
          outbox.delete(existing.clientId);
        }
      }
    } catch (_) {}
  }

  Future<bool> switchSpace(String partitionKey) async {
    if (!_coreReady) {
      await ChatDraftStore.instance.setActiveScope(partitionKey);
      controller.switchSpace(partitionKey);
      return true;
    }
    try {
      await ChatDraftStore.instance.flush();
      await stopLiveStreams();
      final session = await ffi.switchSavedSpace(partitionKey: partitionKey);
      _resetPreferences();
      controller.switchSpace(session.spacePartitionKey);
      await _activateDraftScope(session.spacePartitionKey);
      await appearance.restore();
      if (session.spaceKind == ffi_types.MobileSpaceKind.enterprise) {
        unawaited(refreshEnterpriseBranding(session.serverUrl));
      } else {
        controller.clearEnterpriseBranding();
      }
      if (session.hasToken) {
        controller.setConnectionMode(ConnectionMode.liveBackend);
        await syncActiveSpace();
        await startLiveStreams();
      }
      unawaited(nativeCalendarSync.loadForActiveSpace(syncIfDue: session.hasToken));
      return true;
    } catch (err) {
      debugPrint('[LiveBackendService] switchSpace failed: $err');
      _lastError = err.toString();
      notifyListeners();
      return false;
    }
  }

  Future<void> signOutActive({bool wipeLocal = false}) async {
    final activeId = controller.activeSpace?.id;
    if (!wipeLocal) {
      await ChatDraftStore.instance.flush();
    }
    await stopLiveStreams();
    if (_coreReady && activeId != null && controller.isLive) {
      try {
        await ffi.signOut(partitionKey: activeId, wipeLocal: wipeLocal);
      } catch (err) {
        debugPrint('[LiveBackendService] signOut error: $err');
      }
    }
    if (wipeLocal && activeId != null) {
      ChatDraftStore.instance.clearScope(activeId);
      await _wipeDraftAttachmentsForPartition(activeId);
    }
    await nativeCalendarSync.handleSpaceSignOut(activeId, wipeLocal: wipeLocal);
    _resetPreferences();
    controller.signOut();
  }

  /// Signs out and optionally wipes a specific saved space partition (e.g. leaving an enterprise space).
  Future<void> signOutSpace(String partitionKey, {bool wipeLocal = true}) async {
    final isActive = controller.activeSpace?.id == partitionKey;
    if (isActive && !wipeLocal) {
      await ChatDraftStore.instance.flush();
    }
    if (isActive) {
      await stopLiveStreams();
    }
    if (_coreReady && controller.isLive) {
      try {
        await ffi.signOut(partitionKey: partitionKey, wipeLocal: wipeLocal);
      } catch (err) {
        debugPrint('[LiveBackendService] signOutSpace($partitionKey) error: $err');
      }
    }
    if (wipeLocal) {
      ChatDraftStore.instance.clearScope(partitionKey);
      await _wipeDraftAttachmentsForPartition(partitionKey);
    }
    await nativeCalendarSync.handleSpaceSignOut(partitionKey, wipeLocal: wipeLocal);
    controller.removeSpace(partitionKey);
    if (isActive) _resetPreferences();
    if (isActive && controller.activeSpace != null && controller.isLive) {
      await switchSpace(controller.activeSpace!.id);
    }
  }

  // ---------------------------------------------------------------------------
  // Server JSON -> AppController Mappers
  // ---------------------------------------------------------------------------

  void _syncSavedSpacesToController(
    List<ffi_types.MobileSpaceSession> sessions, {
    String? activePartitionKey,
  }) {
    final spaces = <SavedSpace>[
      for (final s in sessions)
        SavedSpace(
          id: s.spacePartitionKey,
          kind: s.spaceKind == ffi_types.MobileSpaceKind.enterprise ? SpaceKind.enterprise : SpaceKind.personal,
          name: s.spaceKind == ffi_types.MobileSpaceKind.enterprise
              ? LocalizedText.same(s.enterpriseName ?? '企业空间')
              : AppController.defaultPersonalName,
          serverUrl: s.serverUrl,
          enterpriseName: s.enterpriseName,
        ),
    ];
    for (final existing in List<SavedSpace>.of(controller.savedSpaces)) {
      if (!spaces.any((s) => s.id == existing.id)) {
        controller.removeSpace(existing.id);
      }
    }
    for (final sp in spaces) {
      controller.addSpace(sp, activate: sp.id == activePartitionKey);
    }
  }

  @visibleForTesting
  void applyBootstrapSnapshotForTest(ffi_types.BootstrapSnapshot snap) => _applyBootstrapJson(snap);

  void _applyBootstrapJson(ffi_types.BootstrapSnapshot snap) {
    final root = jsonDecode(snap.rawJson);
    if (root is! Map<String, dynamic>) return;

    final workspace = root['workspace'] as Map<String, dynamic>? ?? const <String, dynamic>{};
    final uid = (workspace['userId'] ?? snap.userId).toString();
    final uname = (workspace['username'] ?? snap.username ?? uid).toString();
    final profileName = workspace['displayName']?.toString().trim() ?? '';
    final profileAvatar = workspace['avatarUrl']?.toString();
    if (uid.isNotEmpty) {
      controller.signIn(
        user: AppUser(
          id: uid,
          displayName: profileName.isNotEmpty ? profileName : uname,
          username: uname,
          avatarUrl: (profileAvatar != null && profileAvatar.isNotEmpty) ? profileAvatar : null,
        ),
        serverUrl: controller.activeSpace?.serverUrl ?? controller.serverUrl,
        mode: ConnectionMode.liveBackend,
      );
    }

    final spaceCtx = root['spaceContext'] as Map<String, dynamic>? ?? const <String, dynamic>{};
    final policyState = (spaceCtx['policyState'] ?? 'active').toString().toLowerCase();
    controller.setEnterpriseFailClosed(policyState == 'paused' || policyState == 'blocked');

    final tasks = activeTasksFromRuns(root['activeRuns'] as List? ?? const []);
    final runningBotIds = tasks.map((task) => task.botId).toSet();
    controller.applyTasks(tasks);

    final botsRaw = (root['bots'] as List? ?? const <dynamic>[]).whereType<Map<String, dynamic>>();
    final dmToBot = <String, String>{};
    final bots = <BotProfile>[];
    for (final b in botsRaw) {
      final id = (b['id'] ?? '').toString();
      if (id.isEmpty) continue;
      final dmId = b['dmChannelId']?.toString();
      if (dmId != null && dmId.isNotEmpty) dmToBot[dmId] = id;
      final parsed = parseBotProfileFromJson(
        b,
        existing: controller.botById(id),
        working: runningBotIds.contains(id),
      );
      if (parsed != null) bots.add(parsed);
    }
    controller.applyBots(bots);

    final latestByChannel = <String, ({String? content, String? createdAt})>{};
    final latestRaw = root['latestMessages'];
    if (latestRaw is Map) {
      latestRaw.forEach((k, v) {
        if (v is Map) {
          final content = v['content']?.toString();
          final createdAt = _nonEmptyString(v['createdAt'] ?? v['created_at']);
          if (content != null || createdAt != null) {
            latestByChannel[k.toString()] = (content: content, createdAt: createdAt);
          }
        }
      });
    } else if (latestRaw is List) {
      for (final m in latestRaw.whereType<Map>()) {
        final cid = _nonEmptyString(m['channelId'] ?? m['channel_id']);
        if (cid == null) continue;
        final content = m['content']?.toString();
        final createdAt = _nonEmptyString(m['createdAt'] ?? m['created_at']);
        if (content != null || createdAt != null) {
          latestByChannel[cid] = (content: content, createdAt: createdAt);
        }
      }
    }

    final channelsRaw = (root['channels'] as List? ?? const <dynamic>[]).whereType<Map<String, dynamic>>();
    final conversations = <ConversationSummary>[];
    for (final c in channelsRaw) {
      final id = (c['id'] ?? '').toString();
      if (id.isEmpty) continue;
      final kind = (c['kind'] ?? 'bot_dm').toString();
      if (kind == 'agent_dm' || kind == 'bot_side_chat') continue;
      final name = (c['name'] ?? '').toString();
      final channelAvatarUrl = c['hasAvatar'] == true ? c['avatarUrl']?.toString() : null;
      final isGroupChannel = kind == 'group';
      final memberBotIds = <String>[];
      if (dmToBot.containsKey(id)) {
        memberBotIds.add(dmToBot[id]!);
      } else if (c['botIds'] is List) {
        memberBotIds.addAll((c['botIds'] as List).map((e) => e.toString()).where((e) => e.isNotEmpty));
      } else if (!isGroupChannel && bots.isNotEmpty) {
        // Only fall back to a bot that has no authoritative dmChannelId yet;
        // never hijack the primary bot with an orphan/foreign `bot_dm` channel.
        final unbound = bots.where((b) => b.dmChannelId == null || b.dmChannelId!.isEmpty).toList();
        if (unbound.isNotEmpty) {
          final byName = unbound.where((b) => b.name.zh.trim() == name.trim()).firstOrNull;
          memberBotIds.add((byName ?? unbound.first).id);
        }
      }
      if (!isGroupChannel && memberBotIds.isEmpty) continue;
      final botObj = !isGroupChannel && memberBotIds.isNotEmpty ? controller.botById(memberBotIds.first) : null;
      final botName = botObj?.name.zh.trim() ?? '';
      final displayTitle = isGroupChannel
          ? (name.isNotEmpty ? name : id)
          : (botName.isNotEmpty ? botName : (name.isNotEmpty ? name : id));
      final latest = latestByChannel[id];
      final latestContent = latest?.content?.trim() ?? '';
      final preview = latestContent.isNotEmpty ? latestContent : (c['description']?.toString() ?? '');
      final effectiveUpdatedAt = latest?.createdAt ?? _nonEmptyString(c['updatedAt'] ?? c['updated_at']);
      final existingUnread = id == _activeChannelId
          ? 0
          : (_unreadByChannel[id]?.count ?? controller.conversationById(id)?.unread ?? 0);
      conversations.add(
        ConversationSummary(
          id: id,
          title: LocalizedText.same(displayTitle),
          botIds: memberBotIds,
          lastMessage: LocalizedText.same(preview.isEmpty ? '点击开始对话' : preview),
          timeLabel: _formatIsoShort(effectiveUpdatedAt),
          section: kind == 'life' ? ConversationSection.life : ConversationSection.work,
          unread: existingUnread,
          muted: c['notificationsMuted'] == true,
          hiddenFromSidebar: c['hiddenFromSidebar'] == true,
          avatarUrl: isGroupChannel ? channelAvatarUrl : (channelAvatarUrl ?? botObj?.avatarUrl),
          subtitle: memberBotIds.length > 1
              ? LocalizedText('${memberBotIds.length} 个机器人', '${memberBotIds.length} bots')
              : null,
        ),
      );
    }
    controller.applyConversations(conversations);
  }

  /// Syncs authoritative per-channel unread counts from
  /// `GET /api/v0/notification-state?unreadOnly=true`, serialized so an older
  /// response can never resurrect a badge after a more recent read.
  Future<void> syncChannelUnread() async {
    if (!controller.isLive || !controller.isSignedIn) return;
    if (_unreadSyncInFlight) {
      _unreadSyncQueued = true;
      return;
    }
    _unreadSyncInFlight = true;
    final generation = _unreadGeneration;
    final scope = controller.activeSpace?.id;
    try {
      final raw = await apiRequest(
        method: 'GET',
        apiPath: '/api/v0/notification-state?unreadOnly=true',
      );
      if (generation != _unreadGeneration || scope != controller.activeSpace?.id || !controller.isSignedIn) {
        return;
      }
      final decoded = jsonDecode(raw);
      if (decoded is! Map<String, dynamic>) return;
      final unreadRaw = decoded['unreadByChannel'];
      if (unreadRaw is! Map) return;

      final nextMap = <String, ({int count, String? throughSequence, String? throughNotificationSequence})>{};
      unreadRaw.forEach((k, v) {
        final channelId = k.toString().trim();
        if (channelId.isEmpty || v is! Map) return;
        final rawCount = v['count'];
        final count = rawCount is num ? rawCount.toInt() : int.tryParse(rawCount?.toString() ?? '') ?? 0;
        if (count <= 0) return;
        nextMap[channelId] = (
          count: count,
          throughSequence: _nonEmptyString(v['throughSequence'] ?? v['through_sequence']),
          throughNotificationSequence:
              _nonEmptyString(v['throughNotificationSequence'] ?? v['through_notification_sequence']),
        );
      });
      _unreadByChannel = nextMap;
      final displayCounts = <String, int>{
        for (final entry in nextMap.entries)
          if (entry.key != _activeChannelId) entry.key: entry.value.count,
      };
      controller.applyChannelUnreadCounts(displayCounts);
    } catch (err) {
      debugPrint('[LiveBackendService] syncChannelUnread failed: $err');
    } finally {
      _unreadSyncInFlight = false;
      if (_unreadSyncQueued && generation == _unreadGeneration && scope == controller.activeSpace?.id) {
        _unreadSyncQueued = false;
        unawaited(syncChannelUnread());
      }
    }
  }

  static String? _messagePreviewText(ChatMessage msg) {
    final text = msg.text.zh.trim();
    if (text.isNotEmpty) return text;
    final attachments = msg.data['attachments'];
    if (attachments is List && attachments.isNotEmpty) {
      final names = <String>[
        for (final a in attachments.whereType<Map>())
          if ((a['name'] ?? '').toString().trim().isNotEmpty) a['name'].toString().trim(),
      ];
      if (names.isNotEmpty) return names.join(', ');
    }
    return null;
  }

  /// Syncs real pinned bots, custom sections, and channel-to-section mapping
  /// from `GET /api/v0/settings/sidebar`.
  Future<void> _syncEnterpriseEffectivePolicy() async {
    if (!controller.isEnterprise) {
      controller.setEnterpriseEffectivePolicy(null);
      return;
    }
    try {
      final raw = await ffi.apiRequest(
        method: 'GET',
        apiPath: '/api/v1/me/effective-policy',
      );
      final decoded = jsonDecode(raw);
      if (decoded is! Map<String, dynamic>) return;
      controller.setEnterpriseEffectivePolicy(
        MobileEnterprisePolicySnapshot.fromJson(decoded),
      );
    } catch (_) {
      // Older Hub without Spec 017 unified policy endpoint: keep current state gracefully.
    }
    try {
      final sessionRaw = await ffi.apiRequest(
        method: 'GET',
        apiPath: '/api/auth/get-session',
      );
      final sessionDecoded = jsonDecode(sessionRaw);
      final hubUser = sessionDecoded is Map<String, dynamic> ? sessionDecoded['user'] : null;
      if (hubUser is Map<String, dynamic>) {
        final hubDisplayName = hubUser['displayName']?.toString().trim() ?? '';
        final hubEmail = hubUser['email']?.toString().trim() ?? '';
        if (hubDisplayName.isNotEmpty || hubEmail.isNotEmpty) {
          controller.updateUserProfile(
            displayName: hubDisplayName.isNotEmpty ? hubDisplayName : null,
            email: hubEmail.isNotEmpty ? hubEmail : null,
          );
        }
      }
    } catch (_) {
      // Best-effort Hub session identity enrichment.
    }
  }

  Future<void> _syncSidebarLayout() async {
    try {
      final raw = await ffi.apiRequest(method: 'GET', apiPath: '/api/v0/settings/sidebar');
      final decoded = jsonDecode(raw);
      if (decoded is! Map<String, dynamic>) return;
      final pinnedIds = (decoded['pinnedIds'] as List? ?? const <dynamic>[])
          .map((e) => e.toString())
          .where((s) => s.isNotEmpty)
          .toList();
      final sectionsRaw = (decoded['sections'] as List? ?? const <dynamic>[]).whereType<Map<String, dynamic>>();
      final sections = <SidebarSectionSpec>[
        for (final sec in sectionsRaw)
          if ((sec['id']?.toString() ?? '').isNotEmpty)
            SidebarSectionSpec(
              id: sec['id'].toString(),
              name: (sec['name'] ?? '').toString(),
              collapsed: sec['collapsed'] == true,
            ),
      ];
      final mapRaw = decoded['sectionByChannel'] as Map? ?? const <dynamic, dynamic>{};
      final sectionByChannel = <String, String>{};
      mapRaw.forEach((k, v) {
        final key = k.toString();
        final val = v?.toString() ?? '';
        if (key.isNotEmpty && val.isNotEmpty) {
          sectionByChannel[key] = val;
        }
      });
      controller.applySidebarLayout(
        pinnedIds: pinnedIds,
        sections: sections,
        sectionByChannel: sectionByChannel,
      );
    } catch (err) {
      debugPrint('[LiveBackendService] _syncSidebarLayout failed: $err');
    }
  }

  /// Enriches multi-bot group channels with real member `botIds` from `GET /api/v0/groups`.
  Future<void> _syncGroups() async {
    try {
      final raw = await ffi.apiRequest(method: 'GET', apiPath: '/api/v0/groups');
      final decoded = jsonDecode(raw);
      final list = decoded is Map
          ? (decoded['groups'] as List? ?? decoded['items'] as List? ?? const <dynamic>[])
          : (decoded is List ? decoded : const <dynamic>[]);
      final membersByChannel = <String, List<String>>{};
      for (final g in list.whereType<Map>()) {
        final cid = (g['channelId'] ?? g['id'] ?? '').toString();
        if (cid.isEmpty) continue;
        final bots = <String>[];
        if (g['botIds'] is List) {
          bots.addAll((g['botIds'] as List).map((e) => e.toString()));
        } else if (g['members'] is List) {
          for (final m in (g['members'] as List).whereType<Map>()) {
            final bid = (m['botId'] ?? m['id'] ?? '').toString();
            if (bid.isNotEmpty) bots.add(bid);
          }
        }
        if (bots.isNotEmpty) membersByChannel[cid] = bots;
      }
      if (membersByChannel.isEmpty) return;
      final updated = <ConversationSummary>[
        for (final c in controller.conversations)
          if (membersByChannel.containsKey(c.id))
            ConversationSummary(
              id: c.id,
              title: c.title,
              botIds: membersByChannel[c.id]!,
              lastMessage: c.lastMessage,
              timeLabel: c.timeLabel,
              section: c.section,
              unread: c.unread,
              typing: c.typing,
              muted: c.muted,
              tag: c.tag,
              subtitle: membersByChannel[c.id]!.length > 1
                  ? LocalizedText('${membersByChannel[c.id]!.length} 个机器人', '${membersByChannel[c.id]!.length} bots')
                  : c.subtitle,
              avatarUrl: c.avatarUrl,
              sectionId: c.sectionId,
              hiddenFromSidebar: c.hiddenFromSidebar,
            )
          else
            c,
      ];
      controller.applyConversations(updated);
    } catch (_) {}
  }

  /// Fetches real uploaded avatar images for bots & channels using authenticated `apiGetBytes`.
  Future<void> _prefetchAvatars() async {
    final urls = <String>{
      if (controller.user?.avatarUrl != null && controller.user!.avatarUrl!.isNotEmpty) controller.user!.avatarUrl!,
      for (final b in controller.bots)
        if (b.avatarUrl != null && b.avatarUrl!.isNotEmpty) b.avatarUrl!,
      for (final c in controller.conversations)
        if (c.avatarUrl != null && c.avatarUrl!.isNotEmpty) c.avatarUrl!,
    };
    for (final url in urls) {
      if (controller.avatarBytesFor(url) != null || !_avatarInFlight.add(url)) {
        continue;
      }
      unawaited(_fetchOneAvatar(url));
    }
  }

  Future<void> _fetchOneAvatar(String url) async {
    try {
      final raw = await ffi.apiGetBytes(apiPath: url);
      if (raw.isNotEmpty) {
        controller.putAvatarBytes(url, Uint8List.fromList(raw));
      }
    } catch (err) {
      debugPrint('[LiveBackendService] avatar fetch ($url) skipped: $err');
    } finally {
      _avatarInFlight.remove(url);
    }
  }

  /// Refreshes outcomes and plugin work from the server using desktop's exact
  /// pagination, grouping, and attention rules.
  Future<void> refreshOutcomes() => _syncOutcomesAndPluginWork();

  /// Fetches full outcome detail (`GET /api/v0/outcomes/{id}`) and stores it
  /// in [OutcomesStore].
  Future<OutcomeRecord?> fetchOutcomeDetail(String outcomeId) =>
      outcomes.loadOutcomeDetail(OutcomesStore.of(controller), outcomeId);

  Future<void> completeOutcomeTodo(String outcomeId, {int? expectedRevision}) async {
    if (!controller.isLive) return;
    await apiRequest(
      method: 'POST',
      apiPath: '/api/v0/outcomes/${Uri.encodeComponent(outcomeId)}/actions',
      bodyJson: jsonEncode(<String, Object?>{
        'action': 'complete',
        if (expectedRevision != null) 'expectedRevision': expectedRevision,
        'clientRequestId': _nextClientId('mob-complete'),
      }),
    );
    await _syncOutcomesAndPluginWork();
  }

  Future<void> updateOutcomeDueDate(String outcomeId, DateTime? due) async {
    if (!controller.isLive) return;
    await apiRequest(
      method: 'PUT',
      apiPath: '/api/v0/outcomes/${Uri.encodeComponent(outcomeId)}/due',
      bodyJson: jsonEncode(<String, Object?>{
        'dueAt': due?.toUtc().toIso8601String(),
        'clientRequestId': _nextClientId('mob-due'),
      }),
    );
    await _syncOutcomesAndPluginWork();
  }

  Future<void> convertOutcomeToGoal(String outcomeId, int expectedRevision, {String? botId}) async {
    if (!controller.isLive) return;
    await apiRequest(
      method: 'POST',
      apiPath: '/api/v0/outcomes/${Uri.encodeComponent(outcomeId)}/convert',
      bodyJson: jsonEncode(<String, Object?>{
        'targetKind': 'standard',
        'expectedRevision': expectedRevision,
        if (botId != null && botId.isNotEmpty) 'botId': botId,
        'autoPlan': true,
        'clientRequestId': _nextClientId('mob-convert'),
      }),
    );
    await _syncOutcomesAndPluginWork();
  }

  Future<void> acknowledgePluginWork(String id, int revision) async {
    if (!controller.isLive) return;
    await apiRequest(
      method: 'POST',
      apiPath: '/api/v0/plugin-work/${Uri.encodeComponent(id)}/acknowledge',
      bodyJson: jsonEncode(<String, Object?>{'revision': revision}),
    );
    await _syncOutcomesAndPluginWork();
  }

  Future<void> submitOutcomeIntake(String text, {String? botId, bool botSpecified = false}) async {
    if (!controller.isLive) return;
    await apiRequest(
      method: 'POST',
      apiPath: '/api/v0/outcomes/intake',
      bodyJson: jsonEncode(<String, Object?>{
        'text': text,
        if (botId != null && botId.isNotEmpty) 'botId': botId,
        if (botSpecified) 'botSpecified': true,
        'clientRequestId': _nextClientId('mob-intake'),
      }),
    );
    await _syncOutcomesAndPluginWork();
  }

  /// Parses raw `GET /api/v0/plugin-work?includeAll=true` JSON into [PluginWorkItem]s
  /// using desktop's `PluginActivity.tsx` semantics, sorted newest-first.
  static List<PluginWorkItem> parsePluginWorkJson(String rawJson) {
    final decoded = jsonDecode(rawJson);
    final list = decoded is Map
        ? (decoded['items'] as List? ?? decoded['pluginWork'] as List? ?? const <dynamic>[])
        : (decoded is List ? decoded : const <dynamic>[]);
    final out = <PluginWorkItem>[];
    for (final raw in list.whereType<Map>()) {
      final plugin = (raw['plugin'] ?? '').toString().trim();
      final summary = raw['summary'] is Map ? raw['summary'] as Map : null;
      if (plugin.isEmpty || summary == null) continue;
      final id = (raw['id'] ?? 'pw-${out.length}').toString();
      final title = (summary['title'] ?? plugin).toString().trim();
      final detail = summary['detail']?.toString().trim();
      final workspace = summary['workspace']?.toString().trim();
      final rawRev = (summary['revision'] as num?)?.toInt();
      final ackRev = (summary['acknowledgedRevision'] as num?)?.toInt();
      final needsMeVisible = summary['needsMeVisible'] != false;
      final attention = raw['attention']?.toString().trim();
      final state = (raw['state'] ?? 'working').toString().trim().toLowerCase();
      final updatedAt = DateTime.tryParse((raw['updatedAt'] ?? '').toString())?.toLocal() ??
          DateTime.fromMillisecondsSinceEpoch(0);
      out.add(
        PluginWorkItem(
          id: id,
          plugin: LocalizedText.same(plugin.toUpperCase()),
          title: LocalizedText.same(title.isEmpty ? plugin : title),
          revision: rawRev ?? 1,
          acknowledgedRevision: ackRev,
          hasServerRevision: rawRev != null,
          history: detail != null && detail.isNotEmpty
              ? <LocalizedText>[LocalizedText.same(detail)]
              : const <LocalizedText>[],
          updatedAt: updatedAt,
          state: state,
          attention: (attention != null && attention.isNotEmpty) ? attention : null,
          needsMeVisible: needsMeVisible,
          detail: detail,
          workspace: workspace,
          agentType: raw['agentType']?.toString(),
          outcomeId: summary['outcomeId']?.toString(),
          requestRunId: summary['requestRunId']?.toString(),
        ),
      );
    }
    return sortPluginWorkLatestFirst(out);
  }

  /// Applies parsed server outcomes and plugin work to both [OutcomesStore] and
  /// [AppController] using desktop's exact `groupOutcomesLikeDesktop` rules.
  static void applyDesktopAlignedOutcomes({
    required AppController controller,
    required List<OutcomeRecord> records,
    required List<PluginWorkItem> pluginWork,
    DateTime? now,
  }) {
    final clock = now ?? DateTime.now();
    final store = OutcomesStore.of(controller);
    store.applyLiveOutcomes(records);
    store.applyLivePluginWork(pluginWork);

    final grouped = groupOutcomesLikeDesktop(records, clock);
    final pluginAttention = pluginWork.where((w) => w.needsAttention).toList(growable: false);
    final pluginRunning = pluginWork.where((w) => w.isRunning).toList(growable: false);

    final needsMeItems = <NeedsMeItem>[
      for (final o in grouped.needsMe)
        NeedsMeItem(
          id: o.id,
          kind: _needsMeKindForOutcome(o),
          title: o.title,
          meta: outcomeStatusLabel(o, now: clock),
          botId: o.botId.isEmpty ? null : o.botId,
        ),
      for (final w in pluginAttention)
        NeedsMeItem(
          id: 'pw:${w.id}',
          kind: NeedsMeKind.decision,
          title: w.title,
          meta: w.plugin,
        ),
    ];
    controller.applyNeedsMe(needsMeItems);

    final weekEnd = shiftGoalDays(clock, 7);
    final dueThisWeek = records.where((o) {
      if (isFinishedOutcome(o)) return false;
      final ts = outcomeWhenTimestamp(o);
      return ts != null && !ts.isBefore(clock) && ts.isBefore(weekEnd);
    }).length;

    final inProgressSummaries = <OutcomeSummary>[
      for (final o in grouped.inProgress)
        OutcomeSummary(
          id: o.id,
          title: o.title,
          status: outcomeStatusLabel(o, now: clock),
          stepsDone: o.stepsDone,
          stepsTotal: o.stepsTotal,
          due: _formatOptionalDate(outcomeWhenDate(o), outcomeWhenRaw(o)),
          botId: o.botId.isEmpty ? null : o.botId,
        ),
    ];

    final representedRunIds = <String>{
      for (final w in pluginRunning)
        if (w.requestRunId != null && w.requestRunId!.isNotEmpty) w.requestRunId!,
      for (final w in pluginAttention)
        if (w.requestRunId != null && w.requestRunId!.isNotEmpty) w.requestRunId!,
    };
    final liveActivityCount = controller.tasks
        .where((t) => t.origin != 'outcome' && !representedRunIds.contains(t.id) && controller.botById(t.botId) != null)
        .length;

    controller.applyOutcomes(
      inProgressSummaries,
      OutcomeStats(
        needsMe: needsMeItems.length,
        inProgress: grouped.inProgress.length + liveActivityCount + pluginRunning.length,
        dueThisWeek: dueThisWeek,
        doneThisWeek: grouped.recentDone.length,
        acceptedGoals: grouped.acceptedGoalsCount,
        allGoals: grouped.goals.length,
      ),
    );
  }

  static NeedsMeKind _needsMeKindForOutcome(OutcomeRecord o) {
    if (outcomeNeedsApproval(o)) return NeedsMeKind.approval;
    if (o.rawStatus == 'decision_pending' || o.rawStatus == 'human_action_pending') return NeedsMeKind.decision;
    if (o.rawStatus == 'review_pending' || o.rawStatus == 'pending_acceptance') return NeedsMeKind.acceptance;
    return NeedsMeKind.todo;
  }

  static LocalizedText _formatOptionalDate(DateTime? dt, String? raw) {
    if (dt == null) return const LocalizedText.same('');
    final hasClock = raw != null && raw.trim().length > 10;
    final clock = hasClock ? ' ${dt.hour.toString().padLeft(2, '0')}:${dt.minute.toString().padLeft(2, '0')}' : '';
    return LocalizedText.same('${dt.month}/${dt.day}$clock');
  }

  Future<void> _syncActiveRuns() async {
    try {
      final raw = await apiRequest(method: 'GET', apiPath: '/api/v0/activity');
      final decoded = jsonDecode(raw);
      final items = decoded is Map
          ? (decoded['items'] as List? ?? const <dynamic>[])
          : (decoded is List ? decoded : const <dynamic>[]);
      final tasks = activeTasksFromRuns(items);
      controller.applyTasks(tasks);
      final runningBotIds = tasks.map((t) => t.botId).toSet();
      if (controller.bots.isNotEmpty) {
        var changed = false;
        final updatedBots = <BotProfile>[
          for (final b in controller.bots)
            if (b.working != runningBotIds.contains(b.id)) ...<BotProfile>[
              (() {
                changed = true;
                return b.copyWith(working: runningBotIds.contains(b.id));
              })(),
            ] else
              b,
        ];
        if (changed) controller.applyBots(updatedBots);
      }
    } catch (err) {
      debugPrint('[LiveBackendService] _syncActiveRuns failed: $err');
    }
  }

  Future<void> _syncOutcomesAndPluginWork({bool includeActiveRuns = true}) async {
    final store = OutcomesStore.of(controller);
    try {
      final rawItems = <Map>[];
      String? cursor;
      for (var page = 0; page < 50; page++) {
        final query = cursor == null || cursor.isEmpty
            ? 'includeArchived=true&limit=100'
            : 'includeArchived=true&limit=100&cursor=${Uri.encodeQueryComponent(cursor)}';
        final raw = await apiRequest(method: 'GET', apiPath: '/api/v0/outcomes?$query');
        final decoded = jsonDecode(raw);
        final list = decoded is Map
            ? (decoded['items'] as List? ?? decoded['outcomes'] as List? ?? const <dynamic>[])
            : (decoded is List ? decoded : const <dynamic>[]);
        rawItems.addAll(list.whereType<Map>());
        final next = decoded is Map ? decoded['nextCursor']?.toString() : null;
        if (next == null || next.isEmpty) break;
        cursor = next;
      }

      // Match desktop `api-client.ts`: reconcile ambiguous `human_action_pending` summaries.
      final records = <OutcomeRecord>[];
      for (final row in rawItems) {
        final id = (row['id'] ?? '').toString();
        final existing = id.isEmpty ? null : store.outcomeById(id);
        final rowRev = (row['revision'] as num?)?.toInt() ?? 1;
        final reusableExisting = (existing != null && existing.serverRevision == rowRev) ? existing : null;
        var parsed = parseOutcomeRecordFromWire(row, existing: reusableExisting);
        final needsReconcile = parsed.kind == 'standard' &&
            parsed.rawStatus == 'human_action_pending' &&
            parsed.pendingContractRevision == null &&
            parsed.actionableHumanCount == null &&
            (row['workItems'] is! List || (row['workItems'] as List).isEmpty);
        if (needsReconcile && parsed.id.isNotEmpty) {
          try {
            final detailRaw = await apiRequest(
              method: 'GET',
              apiPath: '/api/v0/outcomes/${Uri.encodeComponent(parsed.id)}',
            );
            final detailDecoded = jsonDecode(detailRaw);
            if (detailDecoded is Map) {
              parsed = parseOutcomeRecordFromWire(detailDecoded, existing: reusableExisting);
            }
          } catch (_) {}
        }
        records.add(parsed);
      }

      List<PluginWorkItem> pluginWork = const <PluginWorkItem>[];
      if (!controller.enterpriseFailClosed) {
        try {
          final pwRaw = await apiRequest(method: 'GET', apiPath: '/api/v0/plugin-work?includeAll=true');
          pluginWork = parsePluginWorkJson(pwRaw);
        } catch (_) {
          pluginWork = const <PluginWorkItem>[];
        }
      }

      if (includeActiveRuns) {
        await _syncActiveRuns();
      }

      store.setSyncError(null);
      applyDesktopAlignedOutcomes(
        controller: controller,
        records: records,
        pluginWork: pluginWork,
      );
    } catch (err) {
      store.setSyncError(err.toString());
      debugPrint('[LiveBackendService] _syncOutcomesAndPluginWork failed: $err');
    }
  }

  @visibleForTesting
  static CalendarEvent parseScheduleItem(
    Map e, {
    required int index,
    String? botName,
    DateTime? now,
  }) {
    final clock = now ?? DateTime.now();
    final rawStart = (e['startAt'] ?? e['start_at'] ?? e['dueAt'] ?? e['date'] ?? '').toString();
    final dt = DateTime.tryParse(rawStart)?.toLocal() ?? clock;
    final rawKind = (e['kind'] ?? '').toString().trim().toLowerCase();
    final kind = switch (rawKind) {
      'routine_run' => CalendarEventKind.routine,
      'human_task' => CalendarEventKind.humanTask,
      'todo' => CalendarEventKind.todo,
      'external_event' => CalendarEventKind.external,
      _ => CalendarEventKind.goalDue,
    };
    final allDay = e['allDay'] == true || e['all_day'] == true;
    final timeLabel = allDay ? null : '${dt.hour.toString().padLeft(2, '0')}:${dt.minute.toString().padLeft(2, '0')}';
    final title = (e['title'] ?? '日程').toString().trim();
    final desc = (e['description'] ?? '').toString().trim();
    final metaParts = <String>[
      if (botName != null && botName.trim().isNotEmpty) botName.trim(),
      if (desc.isNotEmpty && desc != title) desc,
    ];
    final status = (e['status'] ?? '').toString().trim().toLowerCase();
    final isDone = const <String>{'accepted', 'completed', 'done', 'cancelled', 'archived'}.contains(status);
    final todayStart = DateTime(clock.year, clock.month, clock.day);
    final overdue = !isDone &&
        kind != CalendarEventKind.routine &&
        (allDay ? DateTime(dt.year, dt.month, dt.day).isBefore(todayStart) : dt.isBefore(clock));

    final idStr = (e['id'] ?? 'ev-$index').toString();
    final outcomeId = (e['outcomeId'] ?? e['outcome_id'])?.toString().trim();
    var workItemId = (e['workItemId'] ?? e['work_item_id'])?.toString().trim();
    if ((workItemId == null || workItemId.isEmpty) &&
        rawKind == 'human_task' &&
        idStr.startsWith('human_task:')) {
      final rest = idStr.substring('human_task:'.length);
      final candidate = rest.split(':').first.trim();
      if (candidate.isNotEmpty) workItemId = candidate;
    }

    return CalendarEvent(
      id: idStr,
      date: dt,
      timeLabel: timeLabel,
      title: LocalizedText.same(title.isEmpty ? '日程' : title),
      kind: kind,
      meta: LocalizedText.same(metaParts.join(' · ')),
      botId: (e['botId'] ?? e['bot_id'])?.toString(),
      overdue: overdue,
      outcomeId: (outcomeId != null && outcomeId.isNotEmpty) ? outcomeId : null,
      workItemId: (workItemId != null && workItemId.isNotEmpty) ? workItemId : null,
    );
  }

  Future<void> _syncSchedule() async {
    try {
      final raw = await apiRequest(method: 'GET', apiPath: '/api/v0/schedule');
      final decoded = jsonDecode(raw);
      final list = decoded is Map
          ? (decoded['items'] as List? ?? decoded['events'] as List? ?? const <dynamic>[])
          : (decoded is List ? decoded : const <dynamic>[]);
      final events = <CalendarEvent>[];
      for (final e in list.whereType<Map>()) {
        final botId = (e['botId'] ?? e['bot_id'])?.toString();
        final bot = botId == null || botId.isEmpty ? null : controller.botById(botId);
        events.add(
          parseScheduleItem(
            e,
            index: events.length,
            botName: bot?.name.zh,
          ),
        );
      }
      controller.applyEvents(events);
    } catch (_) {}
  }

  Future<void> _syncLibrary() async {
    try {
      final raw = await ffi.apiRequest(method: 'GET', apiPath: '/api/v0/library/entries');
      final decoded = jsonDecode(raw);
      final list = decoded is Map
          ? (decoded['items'] as List? ?? decoded['entries'] as List? ?? const <dynamic>[])
          : (decoded is List ? decoded : const <dynamic>[]);
      controller.applyLibrary(list.whereType<Map>().map(parseLibraryEntry).toList());
    } catch (_) {}
  }

  static LibraryEntry parseLibraryEntry(Map entry) {
    final file = entry['file'] is Map ? entry['file'] as Map : null;
    final note = entry['kind'] == 'note';
    final name = (file?['fileName'] ?? entry['fileName'] ?? entry['title'] ?? '').toString().trim();
    final mime = (file?['mimeType'] ?? entry['mimeType'] ?? '').toString().toLowerCase();
    final extension = note ? null : RegExp(r'\.([a-z0-9]{1,5})$').firstMatch(name.toLowerCase())?.group(1);
    final kind = note ? LibraryKind.note : _parseLibraryKind(extension, mime);
    final snippet = entry['searchSnippet']?.toString().trim() ?? '';
    final size = int.tryParse((file?['byteSize'] ?? entry['byteSize']).toString()) ?? 0;
    final text = mime.startsWith('text/') ||
        mime == 'application/json' ||
        const {'txt', 'md', 'csv', 'tsv', 'json', 'log'}.contains(extension);

    // These endpoints return the whole file. Match desktop's image limit, allow
    // video frame extraction up to 50 MiB, and only load small text files when
    // the library has no excerpt.
    ({String cacheKey, String apiPath})? asset;
    final canPreview = kind == LibraryKind.image
        ? size <= 10 * 1024 * 1024
        : (kind == LibraryKind.video ? size <= 50 * 1024 * 1024 : text && snippet.isEmpty && size <= 256 * 1024);
    if (!note) {
      final sha = entry['assetSha256']?.toString() ??
          file?['sha256']?.toString() ??
          file?['assetSha256']?.toString() ??
          _assetRefRe.firstMatch(entry['assetRef']?.toString() ?? '')?.group(1);
      final output = entry['outputFileUrl']?.toString() ?? '';
      if (sha != null && RegExp(r'^[a-fA-F0-9]{64}$').hasMatch(sha)) {
        asset = (cacheKey: sha, apiPath: '/api/v0/assets/$sha');
      } else if (output.startsWith('/api/v0/outcomes/') && output.endsWith('/file')) {
        asset = (cacheKey: output, apiPath: output);
      }
    }
    final sourceOrigin = (entry['origin'] ?? entry['source'] ?? entry['senderKind'] ?? '').toString().toLowerCase();
    final sourceKind = note
        ? LibrarySourceKind.note
        : (sourceOrigin.contains('user') || sourceOrigin == 'me' || sourceOrigin == 'upload')
            ? LibrarySourceKind.me
            : LibrarySourceKind.bot;
    final archived = entry['archived'] == true || entry['archivedAt'] != null;
    final trashed = entry['trashed'] == true || entry['trashedAt'] != null;
    final updatedAt = DateTime.tryParse((entry['updatedAt'] ?? entry['createdAt'] ?? '').toString());
    final botMap = entry['bot'] is Map ? entry['bot'] as Map : null;
    final rawBotId = (entry['botId'] ?? botMap?['id'])?.toString().trim();
    final rawChannelId = entry['channelId']?.toString().trim();
    final rawOutcomeId = entry['outcomeId']?.toString().trim();
    final rawOutcomeRev = int.tryParse(entry['outcomeRevision']?.toString() ?? '');
    final rawNoteContent = entry['noteContent']?.toString();
    final rawLinked = (entry['linkedOutcomes'] as List? ?? const <dynamic>[])
        .whereType<Map>()
        .map(
          (l) => LibraryLinkedOutcome(
            id: (l['id'] ?? '').toString(),
            title: (l['title'] ?? '').toString(),
            kind: (l['kind'] ?? 'standard').toString(),
            status: (l['status'] ?? 'active').toString(),
            relation: (l['relation'] ?? 'manual').toString(),
            removable: l['removable'] == true,
          ),
        )
        .where((l) => l.id.isNotEmpty)
        .toList(growable: false);
    final linkedGoals = rawLinked.where((l) => l.relation != 'self' && l.kind != 'todo' && l.kind != 'note').length;
    return LibraryEntry(
      id: (entry['id'] ?? '').toString(),
      title: LocalizedText.same((entry['title'] ?? (name.isEmpty ? '文件' : name)).toString()),
      kind: kind,
      meta: LocalizedText.same((entry['sourceLabel'] ?? entry['mimeType'] ?? mime).toString()),
      botId: (rawBotId != null && rawBotId.isNotEmpty) ? rawBotId : null,
      channelId: (rawChannelId != null && rawChannelId.isNotEmpty) ? rawChannelId : null,
      pinned: entry['pinned'] == true,
      linkedGoals: linkedGoals,
      preview: snippet.isEmpty ? null : LocalizedText.same(snippet),
      previewAsset: canPreview ? asset : null,
      documentAsset: kind == LibraryKind.image || kind == LibraryKind.video ? null : asset,
      fileExtension: extension,
      sourceKind: sourceKind,
      archived: archived,
      trashed: trashed,
      updatedAt: updatedAt,
      outcomeId: (rawOutcomeId != null && rawOutcomeId.isNotEmpty) ? rawOutcomeId : null,
      outcomeRevision: rawOutcomeRev,
      noteContent: rawNoteContent,
      syncToMemory: entry['syncToMemory'] == true,
      linkedOutcomes: rawLinked,
    );
  }

  /// Fetches Library notes linked to a given Outcome (`GET /api/v0/library/entries?outcomeId=...&scope=notes`).
  Future<List<LibraryEntry>> fetchLinkedNotesForOutcome(String outcomeId) async {
    final raw = await ffi.apiRequest(
      method: 'GET',
      apiPath: '/api/v0/library/entries?outcomeId=${Uri.encodeQueryComponent(outcomeId)}&scope=notes&limit=20',
    );
    final decoded = jsonDecode(raw);
    final list = decoded is Map
        ? (decoded['items'] as List? ?? const <dynamic>[])
        : (decoded is List ? decoded : const <dynamic>[]);
    return list.whereType<Map>().map(parseLibraryEntry).where((e) => e.kind == LibraryKind.note).toList();
  }

  /// Fetches a single hydrated Library entry (`GET /api/v0/library/entries/{eid}`),
  /// including full Markdown `noteContent` and `linkedOutcomes` for notes.
  Future<LibraryEntry?> fetchLibraryEntry(String entryId) async {
    final raw = await ffi.apiRequest(
      method: 'GET',
      apiPath: '/api/v0/library/entries/${Uri.encodeComponent(entryId)}',
    );
    final decoded = jsonDecode(raw);
    if (decoded is! Map) return null;
    final parsed = parseLibraryEntry(decoded);
    controller.upsertLibraryEntry(parsed);
    return parsed;
  }

  /// Updates a Library note (`PATCH /api/v0/outcomes/{outcomeId}`) and refreshes its entry.
  Future<LibraryEntry?> saveLibraryNote({
    required String entryId,
    required String outcomeId,
    required String title,
    required String description,
    required int expectedRevision,
    bool? syncToMemory,
  }) async {
    await ffi.apiRequest(
      method: 'PATCH',
      apiPath: '/api/v0/outcomes/${Uri.encodeComponent(outcomeId)}',
      bodyJson: jsonEncode(<String, Object?>{
        'title': title.trim(),
        'description': description,
        if (syncToMemory != null) 'syncToMemory': syncToMemory,
        'expectedRevision': expectedRevision,
        'clientRequestId': 'mob-note-save-${DateTime.now().millisecondsSinceEpoch}',
      }),
    );
    return fetchLibraryEntry(entryId);
  }

  /// Sends a Library note and user prompt to an owned active bot's DM channel.
  Future<({String channelId, String messageId, String botName})?> mentionBotFromLibraryNote({
    required String entryId,
    required String targetBotId,
    String? prompt,
  }) async {
    final raw = await ffi.apiRequest(
      method: 'POST',
      apiPath: '/api/v0/library/entries/${Uri.encodeComponent(entryId)}/mention-bot',
      bodyJson: jsonEncode(<String, Object?>{
        'targetBotId': targetBotId,
        if (prompt != null && prompt.trim().isNotEmpty) 'prompt': prompt.trim(),
      }),
    );
    final decoded = jsonDecode(raw);
    if (decoded is! Map) return null;
    final channelId = decoded['channelId']?.toString() ?? '';
    if (channelId.isEmpty) return null;
    return (
      channelId: channelId,
      messageId: decoded['messageId']?.toString() ?? '',
      botName: decoded['botName']?.toString() ?? '',
    );
  }

  /// Generates child to-do outcomes from a Library note while keeping the source note intact.
  Future<({String extractionSource, int createdCount, List<Map<String, String>> drafts, LibraryEntry? entry})?>
      generateLibraryNoteTodos({
    required String entryId,
    required String mode,
    List<Map<String, Object?>>? items,
    String? botId,
    bool dryRun = false,
  }) async {
    final raw = await ffi.apiRequest(
      method: 'POST',
      apiPath: '/api/v0/library/entries/${Uri.encodeComponent(entryId)}/todos',
      bodyJson: jsonEncode(<String, Object?>{
        'mode': mode,
        'items': items ?? const <Map<String, Object?>>[],
        if (botId != null && botId.isNotEmpty) 'botId': botId,
        'dryRun': dryRun,
        if (!dryRun) 'clientRequestId': 'mob-note-todos-${DateTime.now().millisecondsSinceEpoch}',
      }),
    );
    final decoded = jsonDecode(raw);
    if (decoded is! Map) return null;
    LibraryEntry? updated;
    if (decoded['entry'] is Map) {
      updated = parseLibraryEntry(decoded['entry'] as Map);
      controller.upsertLibraryEntry(updated);
    }
    final created = decoded['created'] is List ? (decoded['created'] as List).length : 0;
    final drafts = (decoded['drafts'] as List? ?? const <dynamic>[])
        .whereType<Map>()
        .map(
          (d) => <String, String>{
            'title': (d['title'] ?? '').toString(),
            'description': (d['description'] ?? '').toString(),
            'urgency': (d['urgency'] ?? 'normal').toString(),
          },
        )
        .where((d) => d['title']!.isNotEmpty)
        .toList(growable: false);
    if (!dryRun && created > 0) {
      unawaited(_syncOutcomesAndPluginWork());
    }
    return (
      extractionSource: (decoded['extractionSource'] ?? mode).toString(),
      createdCount: created,
      drafts: drafts,
      entry: updated,
    );
  }

  /// Adds a manual Goal link on a Library entry.
  Future<LibraryEntry?> addLibraryEntryLink(String entryId, String outcomeId) async {
    final raw = await ffi.apiRequest(
      method: 'POST',
      apiPath: '/api/v0/library/entries/${Uri.encodeComponent(entryId)}/links',
      bodyJson: jsonEncode(<String, Object?>{'outcomeId': outcomeId}),
    );
    final decoded = jsonDecode(raw);
    if (decoded is! Map) return null;
    final parsed = parseLibraryEntry(decoded);
    controller.upsertLibraryEntry(parsed);
    return parsed;
  }

  /// Removes a manual Goal link on a Library entry.
  Future<LibraryEntry?> removeLibraryEntryLink(String entryId, String outcomeId) async {
    final raw = await ffi.apiRequest(
      method: 'DELETE',
      apiPath: '/api/v0/library/entries/${Uri.encodeComponent(entryId)}/links/${Uri.encodeComponent(outcomeId)}',
    );
    final decoded = jsonDecode(raw);
    if (decoded is! Map || decoded['entry'] is! Map) return null;
    final parsed = parseLibraryEntry(decoded['entry'] as Map);
    controller.upsertLibraryEntry(parsed);
    return parsed;
  }

  /// Parses a server `bots/{id}` or bootstrap bot map into [BotProfile].
  static BotProfile? parseBotProfileFromJson(
    Map b, {
    BotProfile? existing,
    bool working = false,
  }) {
    final id = (b['id'] ?? '').toString();
    if (id.isEmpty) return null;
    final name = (b['name'] ?? existing?.name.zh ?? 'Bot').toString();
    final desc = (b['description'] ?? existing?.description.zh ?? '').toString();
    final status = (b['status'] ?? '').toString().toLowerCase();
    final colorRaw = b['color']?.toString();
    final iconRaw = b['icon']?.toString();
    final rawAvatarUrl = b['avatarUrl']?.toString().trim();
    final avatarUrl =
        (rawAvatarUrl != null && rawAvatarUrl.isNotEmpty && b['hasAvatar'] != false) ? rawAvatarUrl : null;
    final avatarSpec = BotAvatarSpec.fromServer(
      icon: iconRaw,
      color: colorRaw,
      fallbackName: name,
      avatarUrl: avatarUrl,
    );
    final rawModel = b['model'];
    String? modelProviderId;
    String? modelId;
    String? modelReasoning;
    var modelLabel = '';
    if (rawModel is Map) {
      modelProviderId = rawModel['providerId']?.toString();
      modelId = rawModel['modelId']?.toString();
      modelReasoning = rawModel['reasoning']?.toString();
      modelLabel = modelId ?? '';
    } else if (rawModel is String) {
      modelLabel = rawModel;
    }
    final rawEffective = b['effectiveModel'];
    String? effectiveLabel;
    if (rawEffective is Map) {
      final mid = rawEffective['modelId']?.toString() ?? '';
      final reasoning = rawEffective['reasoning']?.toString();
      if (mid.isNotEmpty) {
        effectiveLabel = (reasoning != null && reasoning.isNotEmpty) ? '$mid · $reasoning' : mid;
        modelReasoning ??= reasoning;
      }
    } else if (rawEffective is String && rawEffective.isNotEmpty) {
      effectiveLabel = rawEffective;
    }
    final notifyEnabled = b['notificationsEnabled'] is bool
        ? b['notificationsEnabled'] as bool
        : (b['notifyLevel'] != null ? b['notifyLevel'].toString() != 'off' : (existing?.notificationsEnabled ?? true));
    final imageGenEnabled = b['imageGenerationEnabled'] is bool
        ? b['imageGenerationEnabled'] as bool
        : (existing?.imageGenerationEnabled ?? true);
    final instructions = b['instructions'] is String
        ? b['instructions'] as String
        : (b['identityRecognition'] is String ? b['identityRecognition'] as String : (existing?.instructions ?? ''));
    final dmId = b['dmChannelId']?.toString() ?? existing?.dmChannelId;
    final titleRaw = b['title'] is String ? (b['title'] as String).trim() : null;
    return BotProfile(
      id: id,
      name: LocalizedText.same(name),
      avatar: avatarSpec,
      description: LocalizedText.same(desc),
      roleTag: titleRaw != null && titleRaw.isNotEmpty ? LocalizedText.same(titleRaw) : null,
      pinned: existing?.pinned ?? false,
      working: working || status == 'working' || status == 'running',
      model: modelLabel,
      memoryCount: existing?.memoryCount ?? 0,
      libraryCount: existing?.libraryCount ?? 0,
      avatarUrl: avatarSpec.avatarUrl,
      dmChannelId: dmId,
      instructions: instructions,
      voice: b['voice']?.toString(),
      notificationsEnabled: notifyEnabled,
      imageGenerationEnabled: imageGenEnabled,
      isPrimary: b['isPrimary'] == true || (existing?.isPrimary ?? false),
      targetComputerId: (b['targetComputerId'] ?? b['assignedComputerId'])?.toString(),
      modelProviderId: modelProviderId,
      modelId: modelId,
      modelReasoning: modelReasoning,
      effectiveModelLabel: effectiveLabel,
      inferenceFallback: b['inferenceFallback'] != null && b['inferenceFallback'] != false,
      updatedAt: b['updatedAt']?.toString() ?? existing?.updatedAt,
    );
  }

  static LocalizedText _parseLocalizedField(Object? raw, String fallback) {
    if (raw is Map) {
      final zh = (raw['zhCn'] ?? raw['zh_cn'] ?? raw['zh'] ?? raw['en'] ?? fallback).toString().trim();
      final en = (raw['en'] ?? raw['zhCn'] ?? raw['zh_cn'] ?? raw['zh'] ?? fallback).toString().trim();
      return LocalizedText(zh.isEmpty ? fallback : zh, en.isEmpty ? fallback : en);
    }
    final text = raw?.toString().trim() ?? '';
    return LocalizedText.same(text.isEmpty ? fallback : text);
  }

  static LocalizedText _pluginCategoryLabel(String raw) {
    final k = raw.trim().toLowerCase();
    return switch (k) {
      'storage' => const LocalizedText('云盘存储', 'Storage'),
      'messaging' || 'communication' => const LocalizedText('通讯', 'Messaging'),
      'productivity' => const LocalizedText('效率', 'Productivity'),
      'developer' || 'dev' => const LocalizedText('开发', 'Developer'),
      'knowledge' || 'notes' => const LocalizedText('知识库', 'Knowledge'),
      'smart_home' || 'smarthome' || 'iot' => const LocalizedText('智能家居', 'Smart Home'),
      'search' || 'web' => const LocalizedText('搜索', 'Search'),
      'custom' => const LocalizedText('自定义', 'Custom'),
      _ => LocalizedText.same(raw.trim().isEmpty ? '工具' : raw.trim()),
    };
  }

  static String? _pluginIconKey(String key, String category, bool hasStorage) {
    if (hasStorage || category.toLowerCase() == 'storage') return 'cloud';
    if (key.contains('wechat') || key.contains('feishu') || key.contains('dingtalk') || key.contains('telegram')) {
      return 'message';
    }
    if (key.contains('mail') || key.contains('gmail')) return 'mail';
    if (key.contains('github') || key.contains('mcp')) return 'code';
    if (key.contains('home')) return 'house';
    if (key.contains('map') || key.contains('amap')) return 'map';
    if (key.contains('siyuan') || key.contains('notion') || key.contains('obsidian')) return 'book';
    return null;
  }

  /// Maps one `GET /api/v0/plugins` card to a [PluginItem] (shared with [LivePluginsGateway]).
  static PluginItem parsePluginCard(Map<dynamic, dynamic> p) {
    final key = (p['key'] ?? p['pluginKey'] ?? p['id'] ?? '').toString().trim();
    final name = _parseLocalizedField(p['name'], key.isEmpty ? 'Plugin' : key);
    final desc = _parseLocalizedField(p['description'], '');
    final rawCat = p['category'] is Map
        ? _parseLocalizedField(p['category'], 'Tools')
        : _pluginCategoryLabel((p['category'] ?? '').toString());
    final authorRaw = p['author'];
    final publisher = authorRaw == null ? null : _parseLocalizedField(authorRaw, '');
    final installed = p['installed'] == true;
    final connected = p['connected'] == true;
    final connStatus = (p['connectionStatus'] ?? '').toString().toLowerCase();
    final authKind = (p['authKind'] ?? '').toString().toLowerCase();
    final PluginConnectionState state;
    if (!installed) {
      state = PluginConnectionState.notInstalled;
    } else if (connected || connStatus == 'ready') {
      state = PluginConnectionState.connected;
    } else if (connStatus == 'revoked' || connStatus == 'error') {
      state = PluginConnectionState.expired;
    } else if (authKind == 'qr' && (connStatus == 'needs_auth' || connStatus == 'disconnected')) {
      state = PluginConnectionState.needsScan;
    } else {
      state = PluginConnectionState.installed;
    }
    final connCount = (p['connectionCount'] as num?)?.toInt() ?? (connected ? 1 : 0);
    final toolCount = (p['toolCount'] as num?)?.toInt();
    final hasStorage = p['hasStorage'] == true;
    final source = (p['source'] ?? 'marketplace').toString();
    final author = _parseAuthor(authorRaw);
    final thirdParty = p['thirdParty'] is bool
        ? p['thirdParty'] == true
        : (source != 'marketplace' || (author != null && author.toLowerCase() != 'botseat'));
    return PluginItem(
      id: key,
      name: name,
      description: desc,
      category: rawCat,
      state: state,
      accounts: connCount,
      toolsCount: toolCount,
      featured: p['featured'] == true,
      publisher: publisher,
      iconKey: _pluginIconKey(key, rawCat.en, hasStorage) ?? 'puzzle',
      thirdParty: thirdParty,
      author: author,
      source: source,
      logoUrl: p['logoUrl']?.toString(),
      version: p['version']?.toString(),
      authKind: p['authKind']?.toString(),
    );
  }

  Future<void> refreshPlugins() => _syncPlugins();

  Future<void> _syncPlugins() async {
    try {
      final raw = await ffi.apiRequest(method: 'GET', apiPath: '/api/v0/plugins');
      final decoded = jsonDecode(raw);
      final list = decoded is Map
          ? (decoded['plugins'] as List? ?? decoded['items'] as List? ?? const <dynamic>[])
          : (decoded is List ? decoded : const <dynamic>[]);
      final plugins = <PluginItem>[
        for (final p in list.whereType<Map>()) parsePluginCard(p),
      ];
      controller.applyPlugins(plugins);
      controller.updateSettings(
        (cur) => cur.copyWith(
          installedPlugins: plugins.where((p) => p.state != PluginConnectionState.notInstalled).length,
        ),
      );
    } catch (err) {
      debugPrint('[LiveBackendService] _syncPlugins failed: $err');
    }

    // Best-effort sync of GitHub `botseat-plugin` community plugins and remote plugin sources.
    try {
      final rawGh = await ffi.apiRequest(
        method: 'GET',
        apiPath: '/api/v0/plugins/online-directory?source=github_community&limit=30',
      );
      final decoded = jsonDecode(rawGh);
      if (decoded is Map && decoded['items'] is List) {
        controller.applyCommunityPlugins(<OnlineMarketplaceApp>[
          for (final item in (decoded['items'] as List).whereType<Map>()) parseOnlineApp(item),
        ]);
      }
    } catch (err) {
      debugPrint('[LiveBackendService] community plugin sync failed: $err');
    }
    try {
      await fetchPluginSources();
    } catch (err) {
      debugPrint('[LiveBackendService] plugin source sync failed: $err');
    }
  }

  static String? _parseAuthor(Object? raw) {
    if (raw is String && raw.trim().isNotEmpty) return raw.trim();
    if (raw is Map && raw['name'] is String && (raw['name'] as String).trim().isNotEmpty) {
      return (raw['name'] as String).trim();
    }
    return null;
  }

  /// Parses one `OnlineDirectoryApp` JSON object from `/api/v0/plugins/online-directory*`.
  static OnlineMarketplaceApp parseOnlineApp(Map<dynamic, dynamic> raw) {
    final map = Map<String, dynamic>.from(raw);
    final fields = <OnlineMarketplaceField>[
      for (final f in (map['fields'] as List? ?? const <dynamic>[]).whereType<Map>())
        OnlineMarketplaceField(
          key: (f['key'] ?? '').toString(),
          label: (f['label'] ?? f['key'] ?? '').toString(),
          description: f['description']?.toString(),
          target: (f['target'] ?? 'env').toString(),
          headerName: f['headerName']?.toString(),
          valueTemplate: f['valueTemplate']?.toString(),
          requiredField: f['required'] == true,
          secret: f['secret'] == true,
          defaultValue: f['defaultValue']?.toString(),
        ),
    ];
    return OnlineMarketplaceApp(
      id: (map['id'] ?? '').toString(),
      source: (map['source'] ?? 'mcp_registry').toString(),
      title: (map['title'] ?? map['id'] ?? 'App').toString(),
      titleZh: map['titleZh']?.toString(),
      description: (map['description'] ?? '').toString(),
      descriptionZh: map['descriptionZh']?.toString(),
      version: (map['version'] ?? '').toString(),
      iconUrl: map['iconUrl']?.toString(),
      websiteUrl: map['websiteUrl']?.toString(),
      repositoryUrl: map['repositoryUrl']?.toString(),
      installKind: (map['installKind'] ?? 'remote_free').toString(),
      endpointUrl: map['endpointUrl']?.toString(),
      packageCommand: map['packageCommand']?.toString(),
      packageArgs: <String>[for (final a in (map['packageArgs'] as List? ?? const <dynamic>[])) a.toString()],
      packageUrl: map['packageUrl']?.toString(),
      requiresLocalConfirm: map['requiresLocalConfirm'] == true,
      appSlug: map['appSlug']?.toString(),
      fields: fields,
      installed: map['installed'] == true,
      needsDetail: map['needsDetail'] == true,
      rawJson: map,
    );
  }

  /// Searches the online plugin directory (`GET /api/v0/plugins/online-directory`).
  Future<({List<OnlineMarketplaceApp> items, String? nextCursor, bool hasMore})> searchOnlineDirectory({
    String? query,
    String? cursor,
    int limit = 24,
    String? source,
  }) async {
    final params = <String, String>{'limit': '$limit'};
    if (query != null && query.trim().isNotEmpty) params['q'] = query.trim();
    if (cursor != null && cursor.trim().isNotEmpty) params['cursor'] = cursor.trim();
    if (source != null && source.trim().isNotEmpty) params['source'] = source.trim();
    final qs = Uri(queryParameters: params).query;
    final raw = await ffi.apiRequest(method: 'GET', apiPath: '/api/v0/plugins/online-directory?$qs');
    final decoded = jsonDecode(raw);
    if (decoded is! Map) return (items: const <OnlineMarketplaceApp>[], nextCursor: null, hasMore: false);
    final items = <OnlineMarketplaceApp>[
      for (final item in (decoded['items'] as List? ?? const <dynamic>[]).whereType<Map>()) parseOnlineApp(item),
    ];
    final nextCursor = decoded['nextCursor']?.toString();
    final hasMore = decoded['hasMore'] == true && nextCursor != null && nextCursor.isNotEmpty;
    if (source == null && cursor == null && (query == null || query.trim().isEmpty)) {
      controller.applyOnlineMarketApps(items);
    }
    return (items: items, nextCursor: nextCursor, hasMore: hasMore);
  }

  /// Resolves full install details (`GET /api/v0/plugins/online-directory/app?id=`).
  Future<OnlineMarketplaceApp> fetchOnlineDirectoryApp(String id) async {
    final raw = await ffi.apiRequest(
      method: 'GET',
      apiPath: '/api/v0/plugins/online-directory/app?id=${Uri.encodeComponent(id)}',
    );
    final decoded = jsonDecode(raw);
    if (decoded is Map && decoded['app'] is Map) return parseOnlineApp(decoded['app'] as Map);
    if (decoded is Map && decoded['id'] != null) return parseOnlineApp(decoded);
    throw Exception('Online app detail unavailable');
  }

  /// Installs an online directory app (`POST /api/v0/plugins/online-directory/install`).
  Future<void> installOnlineDirectoryApp({
    required OnlineMarketplaceApp app,
    required Map<String, String> values,
    bool confirmLocalPackage = false,
  }) async {
    await ffi.apiRequest(
      method: 'POST',
      apiPath: '/api/v0/plugins/online-directory/install',
      bodyJson: jsonEncode(<String, Object?>{
        'app': app.toInstallPayload(),
        'values': values,
        'confirmLocalPackage': confirmLocalPackage,
      }),
    );
    controller.markCommunityPluginInstalled(app.id);
    await _syncPlugins();
  }

  /// Lists remote plugin sources from `GET /api/v0/plugin-management`.
  Future<List<PluginSourceSummary>> fetchPluginSources() async {
    final raw = await ffi.apiRequest(method: 'GET', apiPath: '/api/v0/plugin-management');
    final decoded = jsonDecode(raw);
    final rawSources = decoded is Map ? (decoded['sources'] as List? ?? const <dynamic>[]) : const <dynamic>[];
    final parsed = <PluginSourceSummary>[
      for (final s in rawSources.whereType<Map>())
        () {
          final cache = s['catalogCache'] ?? s['catalog_cache'];
          var count = 0;
          if (cache is List) {
            count = cache.length;
          } else if (cache is Map && cache['plugins'] is List) {
            count = (cache['plugins'] as List).length;
          }
          return PluginSourceSummary(
            id: (s['id'] ?? '').toString(),
            name: (s['name'] ?? '').toString(),
            url: (s['url'] ?? '').toString(),
            enabled: s['enabled'] != false,
            lastSyncedAt: (s['lastSyncedAt'] ?? s['last_synced_at'])?.toString(),
            pluginCount: count,
          );
        }(),
    ];
    controller.applyPluginSources(parsed);
    return parsed;
  }

  Future<void> createPluginSource({required String name, required String url}) async {
    await ffi.apiRequest(
      method: 'POST',
      apiPath: '/api/v0/plugin-sources',
      bodyJson: jsonEncode(<String, Object?>{'name': name.trim(), 'url': url.trim()}),
    );
    await fetchPluginSources();
  }

  Future<void> refreshPluginSource(String id) async {
    await ffi.apiRequest(
      method: 'POST',
      apiPath: '/api/v0/plugin-sources/${Uri.encodeComponent(id)}/refresh',
      bodyJson: jsonEncode(<String, Object?>{}),
    );
    await fetchPluginSources();
  }

  Future<void> togglePluginSource(PluginSourceSummary source, bool enabled) async {
    await ffi.apiRequest(
      method: 'PUT',
      apiPath: '/api/v0/plugin-sources/${Uri.encodeComponent(source.id)}',
      bodyJson: jsonEncode(<String, Object?>{'name': source.name, 'url': source.url, 'enabled': enabled}),
    );
    await fetchPluginSources();
  }

  Future<void> deletePluginSource(String id) async {
    await ffi.apiRequest(method: 'DELETE', apiPath: '/api/v0/plugin-sources/${Uri.encodeComponent(id)}');
    await fetchPluginSources();
  }

  /// Imports a custom MCP JSON config (`POST /api/v0/plugins/custom-mcp` with `rawJson`).
  Future<void> importCustomMcp(String rawJson) async {
    await ffi.apiRequest(
      method: 'POST',
      apiPath: '/api/v0/plugins/custom-mcp',
      bodyJson: jsonEncode(<String, Object?>{'rawJson': rawJson, 'confirmStdioExecution': true}),
    );
    await _syncPlugins();
  }

  /// Imports an OpenAPI document as a connector (`POST /api/v0/plugins/openapi/import`).
  Future<void> importOpenApi({
    required String name,
    required String spec,
    String? baseUrlOverride,
    required String authType,
    String? headerName,
    String? secret,
    bool allowPrivate = false,
  }) async {
    final value = secret ?? '';
    final Map<String, Object?> auth = switch (authType) {
      'bearer' => <String, Object?>{'type': 'bearer', 'token': value},
      'api_key_header' => <String, Object?>{
          'type': 'api_key_header',
          'header_name': (headerName == null || headerName.trim().isEmpty) ? 'X-API-Key' : headerName.trim(),
          'value': value,
        },
      'api_key_query' => <String, Object?>{
          'type': 'api_key_query',
          'param_name': (headerName == null || headerName.trim().isEmpty) ? 'api_key' : headerName.trim(),
          'value': value,
        },
      'oauth2' => <String, Object?>{'type': 'oauth2', 'access_token': value},
      _ => <String, Object?>{'type': 'none'},
    };
    await ffi.apiRequest(
      method: 'POST',
      apiPath: '/api/v0/plugins/openapi/import',
      bodyJson: jsonEncode(<String, Object?>{
        'name': name.trim().isEmpty ? 'OpenAPI' : name.trim(),
        'specText': spec,
        if (baseUrlOverride != null && baseUrlOverride.trim().isNotEmpty) 'baseUrlOverride': baseUrlOverride.trim(),
        'auth': auth,
        'allowPrivateEndpoint': allowPrivate,
      }),
    );
    await _syncPlugins();
  }

  Future<Map<String, dynamic>> fetchManagedCatalogConfig() async {
    final raw = await ffi.apiRequest(method: 'GET', apiPath: '/api/v0/plugins/managed-catalog/config');
    final decoded = jsonDecode(raw);
    return decoded is Map<String, dynamic> ? decoded : <String, dynamic>{};
  }

  Future<void> saveManagedCatalogConfig(Map<String, Object?> patch) async {
    await ffi.apiRequest(
      method: 'PUT',
      apiPath: '/api/v0/plugins/managed-catalog/config',
      bodyJson: jsonEncode(patch),
    );
  }

  /// Connects a Pipedream app (`POST /api/v0/plugins/managed-catalog/pipedream/connect`).
  Future<void> connectPipedream({
    required String appSlug,
    String? projectId,
    String? clientId,
    String? clientSecret,
  }) async {
    String? opt(String? v) => (v == null || v.trim().isEmpty) ? null : v.trim();
    // Persist owner credentials so later Pipedream apps (and the online market) reuse them.
    final creds = <String, Object?>{
      if (opt(projectId) != null) 'projectId': opt(projectId),
      if (opt(clientId) != null) 'clientId': opt(clientId),
      if (opt(clientSecret) != null) 'clientSecret': opt(clientSecret),
    };
    if (creds.isNotEmpty) await saveManagedCatalogConfig(<String, Object?>{'pipedream': creds});
    await ffi.apiRequest(
      method: 'POST',
      apiPath: '/api/v0/plugins/managed-catalog/pipedream/connect',
      bodyJson: jsonEncode(<String, Object?>{
        'appSlug': appSlug.trim(),
        if (opt(clientId) != null) 'clientId': opt(clientId),
        if (opt(clientSecret) != null) 'clientSecret': opt(clientSecret),
        if (opt(projectId) != null) 'projectId': opt(projectId),
      }),
    );
    await _syncPlugins();
  }

  /// Connects Composio (`POST /api/v0/plugins/managed-catalog/composio/connect`).
  Future<void> connectComposio({required String mode, String? apiKey, String? mcpUrl}) async {
    // Persist the API key and mode so later Composio connects reuse them.
    if (apiKey != null && apiKey.trim().isNotEmpty) {
      await saveManagedCatalogConfig(<String, Object?>{
        'composio': <String, Object?>{'mode': mode, 'apiKey': apiKey.trim()},
      });
    }
    await ffi.apiRequest(
      method: 'POST',
      apiPath: '/api/v0/plugins/managed-catalog/composio/connect',
      bodyJson: jsonEncode(<String, Object?>{
        'mode': mode,
        if (apiKey != null && apiKey.trim().isNotEmpty) 'apiKey': apiKey.trim(),
        if (mcpUrl != null && mcpUrl.trim().isNotEmpty) 'mcpUrl': mcpUrl.trim(),
      }),
    );
    await _syncPlugins();
  }

  /// Installs a built-in plugin by key via `POST /api/v0/plugins/install`.
  Future<void> installPlugin(String pluginKey) async {
    if (!controller.isLive) return;
    await ffi.apiRequest(
      method: 'POST',
      apiPath: '/api/v0/plugins/install',
      bodyJson: jsonEncode(<String, Object?>{'pluginKey': pluginKey}),
    );
    await _syncPlugins();
  }

  /// Uninstalls a plugin by key via `DELETE /api/v0/plugins/{key}`.
  Future<void> uninstallPlugin(String pluginKey) async {
    if (!controller.isLive) return;
    await ffi.apiRequest(
      method: 'DELETE',
      apiPath: '/api/v0/plugins/${Uri.encodeComponent(pluginKey)}',
    );
    await _syncPlugins();
  }

  /// Installs a custom MCP server JSON payload via `POST /api/v0/plugins/custom-mcp`.
  Future<void> installCustomMcp(String rawConfigJson) async {
    if (!controller.isLive) return;
    await ffi.apiRequest(
      method: 'POST',
      apiPath: '/api/v0/plugins/custom-mcp',
      bodyJson: rawConfigJson,
    );
    await _syncPlugins();
  }

  /// Parses a server `Routine` JSON object (`GET /api/v0/bots/{id}/routines`,
  /// `GET /api/v0/routines/{id}`, etc.) into a [RoutineItem].
  static RoutineItem? parseRoutineItem(
    Map<dynamic, dynamic> raw, {
    required String fallbackBotId,
    LocalizedText? fallbackBotName,
  }) {
    final id = (raw['id'] ?? '').toString().trim();
    if (id.isEmpty) return null;

    final rawBotId =
        (raw['bot_id'] ?? raw['botId'] ?? raw['executor_bot_id'] ?? raw['executorBotId'] ?? '').toString().trim();
    final botId = rawBotId.isNotEmpty ? rawBotId : fallbackBotId;
    final rawBotName = (raw['botName'] ?? raw['bot_name'] ?? '').toString().trim();
    final botName = rawBotName.isNotEmpty ? LocalizedText.same(rawBotName) : fallbackBotName;

    final name = (raw['name'] ?? raw['title'] ?? '例行任务').toString().trim();
    final rawKind = (raw['schedule_kind'] ?? raw['scheduleKind'] ?? 'cron').toString().trim().toLowerCase();
    final scheduleKind = (rawKind == 'interval' || rawKind == 'event') ? rawKind : 'cron';

    final triggerConfig = raw['trigger_config'] is Map
        ? Map<String, dynamic>.from(raw['trigger_config'] as Map)
        : (raw['triggerConfig'] is Map
            ? Map<String, dynamic>.from(raw['triggerConfig'] as Map)
            : <String, dynamic>{});
    final rawSchedules = triggerConfig['schedules'];
    final schedules = <String>[
      if (rawSchedules is List)
        for (final entry in rawSchedules)
          if (entry is String && entry.trim().isNotEmpty) entry.trim(),
    ];
    final singleCron = (raw['cron_expression'] ?? raw['cronExpression'] ?? raw['cronExpr'] ?? '').toString().trim();
    if (schedules.isEmpty && singleCron.isNotEmpty) {
      schedules.add(singleCron);
    }

    final intervalRaw = raw['interval_seconds'] ?? raw['intervalSeconds'];
    final intervalSeconds = intervalRaw is num ? intervalRaw.toInt() : int.tryParse('${intervalRaw ?? ''}');

    final eventSummary = describeRoutineEventTriggers(triggerConfig);
    final LocalizedText schedule;
    if (scheduleKind == 'cron' && schedules.isNotEmpty) {
      final cronLabel = schedules.join(', ');
      schedule = eventSummary != null
          ? LocalizedText('$cronLabel · ${eventSummary.zh}', '$cronLabel · ${eventSummary.en}')
          : LocalizedText.same(cronLabel);
    } else if (scheduleKind == 'interval' && intervalSeconds != null && intervalSeconds > 0) {
      final base = formatRoutineInterval(intervalSeconds);
      schedule = eventSummary != null
          ? LocalizedText('${base.zh} · ${eventSummary.zh}', '${base.en} · ${eventSummary.en}')
          : base;
    } else if (scheduleKind == 'event') {
      schedule = eventSummary ?? const LocalizedText('事件触发', 'Event trigger');
    } else {
      final fallbackSchedule = (raw['schedule'] ?? '').toString().trim();
      schedule = LocalizedText.same(fallbackSchedule.isNotEmpty ? fallbackSchedule : '—');
    }

    final nextRunRaw = (raw['next_run_at'] ?? raw['nextRunAt'] ?? '').toString().trim();
    final nextRun = nextRunRaw.isNotEmpty ? _formatIsoShort(nextRunRaw) : null;

    return RoutineItem(
      id: id,
      botId: botId,
      botName: botName,
      title: LocalizedText.same(name.isEmpty ? '例行任务' : name),
      schedule: schedule,
      scheduleKind: scheduleKind,
      cronExpression: schedules.isNotEmpty ? schedules.join('\n') : (singleCron.isNotEmpty ? singleCron : null),
      intervalSeconds: intervalSeconds,
      triggerConfig: triggerConfig.isEmpty ? null : triggerConfig,
      prompt: (raw['prompt'] ?? '').toString(),
      nextRun: nextRun,
      enabled: raw['paused'] != true && raw['enabled'] != false,
    );
  }

  static List<Map<String, dynamic>> extractEventListeners(Object? triggerConfig) {
    if (triggerConfig is List) {
      return <Map<String, dynamic>>[
        for (final item in triggerConfig) ...extractEventListeners(item),
      ];
    }
    if (triggerConfig is! Map) return const <Map<String, dynamic>>[];
    final map = Map<String, dynamic>.from(triggerConfig);
    final type = (map['type'] ?? '').toString().trim();
    if (type == 'group') {
      final raw = map['listeners'] ?? map['triggers'];
      return extractEventListeners(raw);
    }
    if (type.isNotEmpty && type != 'cron') {
      return <Map<String, dynamic>>[map];
    }
    return const <Map<String, dynamic>>[];
  }

  static bool routineTriggerHasWebhook(Object? triggerConfig) =>
      extractEventListeners(triggerConfig).any((l) => (l['type'] ?? '').toString() == 'webhook');

  static LocalizedText? describeRoutineEventTriggers(Object? triggerConfig) {
    final listeners = extractEventListeners(triggerConfig);
    if (listeners.isEmpty) return null;
    final zhParts = <String>[];
    final enParts = <String>[];
    for (final l in listeners) {
      final type = (l['type'] ?? '').toString();
      switch (type) {
        case 'webhook':
          zhParts.add('Webhook 触发');
          enParts.add('Webhook');
        case 'email':
          final inbox = (l['inbox'] ?? '').toString().trim();
          zhParts.add(inbox.isNotEmpty ? '邮件 · $inbox' : '邮件触发');
          enParts.add(inbox.isNotEmpty ? 'Email · $inbox' : 'Email');
        case 'plugin':
          final pk = (l['plugin'] ?? '').toString().trim();
          zhParts.add(pk.isNotEmpty ? '插件 · $pk' : '插件事件');
          enParts.add(pk.isNotEmpty ? 'Plugin · $pk' : 'Plugin');
        case 'github':
        case 'origin':
          final repo = (l['repo'] ?? '').toString().trim();
          zhParts.add(repo.isNotEmpty ? 'GitHub · $repo' : 'GitHub 事件');
          enParts.add(repo.isNotEmpty ? 'GitHub · $repo' : 'GitHub');
        case 'slack':
          final ch = (l['channel'] ?? '*').toString().trim();
          zhParts.add('Slack · $ch');
          enParts.add('Slack · $ch');
        case 'linear':
          zhParts.add('Linear 事件');
          enParts.add('Linear');
        case 'sentry':
          zhParts.add('Sentry 事件');
          enParts.add('Sentry');
        case 'pagerduty':
          zhParts.add('PagerDuty 事件');
          enParts.add('PagerDuty');
        case 'microsoftTeams':
          zhParts.add('Microsoft Teams');
          enParts.add('Microsoft Teams');
        default:
          zhParts.add('事件触发');
          enParts.add('Event');
      }
    }
    return LocalizedText(zhParts.join(' · '), enParts.join(' · '));
  }

  static LocalizedText formatRoutineInterval(int seconds) {
    if (seconds % 3600 == 0) {
      final h = seconds ~/ 3600;
      return LocalizedText('每 $h 小时', 'Every ${h}h');
    }
    if (seconds % 60 == 0) {
      final m = seconds ~/ 60;
      return LocalizedText('每 $m 分钟', 'Every ${m}m');
    }
    return LocalizedText('每 $seconds 秒', 'Every ${seconds}s');
  }

  /// Refreshes scheduled routines across all bots owned by the user in the active space.
  Future<void> refreshRoutines() async {
    if (!controller.isLive || !controller.isSignedIn) return;
    await _syncRoutines();
  }

  Future<void> _syncRoutines() async {
    final generation = ++_routinesGeneration;
    final scope = controller.activeSpace?.id;
    try {
      var roster = <({String id, LocalizedText name})>[
        for (final bot in controller.bots) (id: bot.id, name: bot.name),
      ];
      if (roster.isEmpty) {
        try {
          final botsRaw = await apiRequest(method: 'GET', apiPath: '/api/v0/bots');
          final botsDecoded = jsonDecode(botsRaw);
          final botsList = botsDecoded is Map
              ? (botsDecoded['bots'] as List? ?? botsDecoded['items'] as List? ?? const <dynamic>[])
              : (botsDecoded is List ? botsDecoded : const <dynamic>[]);
          roster = <({String id, LocalizedText name})>[
            for (final b in botsList.whereType<Map>())
              if ((b['id'] ?? '').toString().trim().isNotEmpty)
                (
                  id: (b['id'] ?? '').toString().trim(),
                  name: LocalizedText.same((b['name'] ?? b['id'] ?? '').toString().trim()),
                ),
          ];
        } catch (_) {}
      }

      if (generation != _routinesGeneration || scope != controller.activeSpace?.id || !controller.isSignedIn) return;
      if (roster.isEmpty) {
        controller.applyRoutines(const <RoutineItem>[]);
        return;
      }

      final perBotResults = await Future.wait<List<RoutineItem>?>(
        roster.map((bot) async {
          try {
            final raw = await apiRequest(
              method: 'GET',
              apiPath: '/api/v0/bots/${Uri.encodeComponent(bot.id)}/routines',
            );
            final decoded = jsonDecode(raw);
            final list = decoded is Map
                ? (decoded['routines'] as List? ?? decoded['items'] as List? ?? const <dynamic>[])
                : (decoded is List ? decoded : const <dynamic>[]);
            return <RoutineItem>[
              for (final item in list.whereType<Map>())
                if (parseRoutineItem(item, fallbackBotId: bot.id, fallbackBotName: bot.name) case final parsed?) parsed,
            ];
          } catch (_) {
            return null;
          }
        }),
      );

      if (generation != _routinesGeneration || scope != controller.activeSpace?.id || !controller.isSignedIn) return;
      final anySucceeded = perBotResults.any((list) => list != null);
      if (!anySucceeded) return;

      final aggregated = <RoutineItem>[];
      final seenIds = <String>{};
      for (final list in perBotResults) {
        if (list == null) continue;
        for (final r in list) {
          if (seenIds.add(r.id)) {
            aggregated.add(r);
          }
        }
      }
      controller.applyRoutines(aggregated);
    } catch (_) {}
  }

  /// Pauses or resumes a routine via `POST /api/v0/routines/{id}/{pause|resume}`
  /// with optimistic update, server reconciliation, and revert on failure.
  Future<RoutineItem?> setRoutineEnabled(String routineId, bool enabled) async {
    if (!controller.isLive || !controller.isSignedIn) return null;
    final existing = controller.routines.where((r) => r.id == routineId).firstOrNull;
    final previous = existing?.enabled ?? !enabled;
    final scope = controller.activeSpace?.id;
    controller.setRoutineEnabled(routineId, enabled);
    try {
      final raw = await apiRequest(
        method: 'POST',
        apiPath: '/api/v0/routines/${Uri.encodeComponent(routineId)}/${enabled ? 'resume' : 'pause'}',
      );
      if (scope != controller.activeSpace?.id || !controller.isSignedIn) return null;
      final decoded = jsonDecode(raw);
      final routineMap = decoded is Map && decoded['routine'] is Map ? decoded['routine'] as Map : null;
      if (routineMap != null) {
        final fallbackBotId = existing?.botId ?? '';
        final fallbackBotName = existing?.botName ?? controller.botById(fallbackBotId)?.name;
        final parsed = parseRoutineItem(
          routineMap,
          fallbackBotId: fallbackBotId,
          fallbackBotName: fallbackBotName,
        );
        if (parsed != null) {
          controller.upsertRoutine(parsed);
          return parsed;
        }
      }
      return controller.routines.where((r) => r.id == routineId).firstOrNull;
    } catch (_) {
      if (scope == controller.activeSpace?.id && controller.isSignedIn) {
        controller.setRoutineEnabled(routineId, previous);
      }
      rethrow;
    }
  }

  /// Triggers an immediate test execution via `POST /api/v0/routines/{id}/test`.
  Future<void> testRunRoutine(String routineId) async {
    if (!controller.isLive || !controller.isSignedIn) return;
    await apiRequest(
      method: 'POST',
      apiPath: '/api/v0/routines/${Uri.encodeComponent(routineId)}/test',
    );
  }

  /// Fetches full routine details via `GET /api/v0/routines/{id}`.
  Future<RoutineItem?> fetchRoutineDetail(String routineId) async {
    if (!controller.isLive || !controller.isSignedIn) {
      return controller.routines.where((r) => r.id == routineId).firstOrNull;
    }
    final raw = await apiRequest(
      method: 'GET',
      apiPath: '/api/v0/routines/${Uri.encodeComponent(routineId)}',
    );
    final decoded = jsonDecode(raw);
    final map =
        decoded is Map && decoded['routine'] is Map ? decoded['routine'] as Map : (decoded is Map ? decoded : null);
    if (map == null) return null;
    final existing = controller.routines.where((r) => r.id == routineId).firstOrNull;
    final fallbackBotId = existing?.botId ?? '';
    final botId = (map['bot_id'] ?? map['botId'] ?? map['executor_bot_id'] ?? fallbackBotId).toString().trim();
    final parsed = parseRoutineItem(
      map,
      fallbackBotId: botId,
      fallbackBotName: controller.botById(botId)?.name ?? existing?.botName,
    );
    if (parsed != null) {
      controller.upsertRoutine(parsed);
    }
    return parsed;
  }

  /// Creates (`POST /api/v0/bots/{botId}/routines`) or updates (`PATCH /api/v0/routines/{id}`)
  /// a routine on the live server and reconciles [AppController.routines].
  Future<RoutineItem?> saveRoutine({
    String? routineId,
    required String botId,
    required String name,
    required String prompt,
    required String scheduleKind,
    String? cronExpression,
    int? intervalSeconds,
    Map<String, dynamic>? triggerConfig,
  }) async {
    if (!controller.isLive || !controller.isSignedIn) return null;
    final body = <String, Object?>{
      'name': name.trim(),
      'prompt': prompt.trim(),
      'scheduleKind': scheduleKind,
      if (scheduleKind == 'cron' && cronExpression != null && cronExpression.trim().isNotEmpty) ...<String, Object?>{
        'cronExpression': cronExpression.split(RegExp(r'[\r\n]+')).map((e) => e.trim()).firstWhere((e) => e.isNotEmpty, orElse: () => cronExpression.trim()),
        'schedules': cronExpression.split(RegExp(r'[\r\n]+')).map((e) => e.trim()).where((e) => e.isNotEmpty).toList(growable: false),
      },
      if (scheduleKind == 'interval' && intervalSeconds != null) 'intervalSeconds': intervalSeconds,
      if (triggerConfig != null) 'triggerConfig': triggerConfig,
    };
    final String raw;
    if (routineId == null || routineId.isEmpty) {
      raw = await apiRequest(
        method: 'POST',
        apiPath: '/api/v0/bots/${Uri.encodeComponent(botId)}/routines',
        bodyJson: jsonEncode(body),
      );
    } else {
      raw = await apiRequest(
        method: 'PATCH',
        apiPath: '/api/v0/routines/${Uri.encodeComponent(routineId)}',
        bodyJson: jsonEncode(body),
      );
    }
    final decoded = jsonDecode(raw);
    final map = decoded is Map && decoded['routine'] is Map ? decoded['routine'] as Map : null;
    final parsed = map == null
        ? null
        : parseRoutineItem(
            map,
            fallbackBotId: botId,
            fallbackBotName: controller.botById(botId)?.name,
          );
    if (parsed != null) {
      controller.upsertRoutine(parsed);
    } else {
      await _syncRoutines();
    }
    return parsed;
  }

  /// Fetches live webhook credentials for a webhook-enabled routine (`GET /api/v0/routines/{id}/webhook`).
  Future<RoutineWebhookDetail?> fetchRoutineWebhook(String routineId) async {
    if (!controller.isLive || !controller.isSignedIn) return null;
    try {
      final raw = await apiRequest(
        method: 'GET',
        apiPath: '/api/v0/routines/${Uri.encodeComponent(routineId)}/webhook',
      );
      final decoded = jsonDecode(raw);
      if (decoded is! Map) return null;
      return _parseRoutineWebhookDetail(decoded);
    } catch (_) {
      return null;
    }
  }

  /// Rotates the Bearer secret for a routine webhook (`POST /api/v0/routines/{id}/webhook/rotate`).
  Future<RoutineWebhookDetail?> rotateRoutineWebhook(String routineId) async {
    if (!controller.isLive || !controller.isSignedIn) return null;
    final raw = await apiRequest(
      method: 'POST',
      apiPath: '/api/v0/routines/${Uri.encodeComponent(routineId)}/webhook/rotate',
      bodyJson: '{}',
    );
    final decoded = jsonDecode(raw);
    if (decoded is! Map) return null;
    return _parseRoutineWebhookDetail(decoded);
  }

  /// Deletes a routine (`DELETE /api/v0/routines/{id}`).
  Future<void> deleteRoutine(String routineId) async {
    if (!controller.isLive || !controller.isSignedIn) return;
    await apiRequest(
      method: 'DELETE',
      apiPath: '/api/v0/routines/${Uri.encodeComponent(routineId)}',
    );
    await _syncRoutines();
  }

  /// Approves a pending approval card (`POST /api/approvals/{id}/approve`).
  Future<void> approveApprovalRequest(String approvalId, {String grantMode = 'once'}) async {
    if (!controller.isLive || !controller.isSignedIn) return;
    await apiRequest(
      method: 'POST',
      apiPath: '/api/approvals/${Uri.encodeComponent(approvalId)}/approve',
      bodyJson: jsonEncode(<String, Object?>{'grantMode': grantMode}),
    );
  }

  /// Denies a pending approval card (`POST /api/approvals/{id}/deny`).
  Future<void> denyApprovalRequest(String approvalId) async {
    if (!controller.isLive || !controller.isSignedIn) return;
    await apiRequest(
      method: 'POST',
      apiPath: '/api/approvals/${Uri.encodeComponent(approvalId)}/deny',
      bodyJson: '{}',
    );
  }

  RoutineWebhookDetail _parseRoutineWebhookDetail(Map<dynamic, dynamic> map) {
    final token = _nonEmptyString(map['bearerToken'] ?? map['key']);
    final authHeader = _nonEmptyString(map['authorizationHeader']) ?? (token != null ? 'Bearer $token' : null);
    return RoutineWebhookDetail(
      webhookId: (map['webhookId'] ?? map['id'] ?? '').toString(),
      routineId: (map['routineId'] ?? '').toString(),
      sourceKind: (map['sourceKind'] ?? 'generic').toString(),
      callbackUrl: (map['callbackUrl'] ?? '').toString(),
      publicUrl: _nonEmptyString(map['publicUrl']),
      authorizationHeader: authHeader,
      bearerToken: token,
      enabled: map['enabled'] != false,
      status: (map['status'] ?? (map['enabled'] == false ? 'paused' : 'connected')).toString(),
      lastTriggeredAt: _nonEmptyString(map['lastTriggeredAt']),
    );
  }

  Future<Map<String, dynamic>?> fetchServerSettingsRaw() async {
    if (!controller.isLive || controller.isEnterprise) return null;
    final raw = await ffi.apiRequest(method: 'GET', apiPath: '/api/v0/server-settings');
    final decoded = jsonDecode(raw);
    return decoded is Map<String, dynamic> ? decoded : null;
  }

  Future<void> refreshServerSettings() => _syncServerSettings();

  Future<void> _syncServerSettings() async {
    if (controller.isEnterprise) return;
    try {
      final decoded = await fetchServerSettingsRaw();
      if (decoded == null) return;
      final inference = decoded['inference'] as Map<String, dynamic>?;
      final defaultProviderId = (inference?['providerId'] ?? '').toString().trim();
      final defaultModel = (inference?['modelId'] ?? inference?['model'] ?? '').toString().trim();
      final defaultReasoning = (inference?['reasoning'] ?? 'medium').toString().trim();
      final quickModel = (inference?['quickModelId'] ?? inference?['fastModelId'] ?? '').toString().trim();
      final providersRaw = (decoded['providers'] as List? ?? const <dynamic>[]).whereType<Map<String, dynamic>>();
      final providers = <ModelProviderSummary>[
        for (final p in providersRaw)
          if (p['connected'] == true || p['enabled'] == true)
            ModelProviderSummary(
              id: (p['id'] ?? '').toString(),
              name: (p['displayName'] ?? p['id'] ?? '').toString(),
              detail: LocalizedText.same((p['baseUrl'] ?? p['apiFormat'] ?? '').toString()),
              local: (p['authKind']?.toString() ?? '') == 'none',
              icon: _nonEmptyString(p['icon']),
              presetId: _nonEmptyString(p['presetId']),
              apiFormat: _nonEmptyString(p['apiFormat']),
            ),
      ];
      controller.applyProviders(providers);
      controller.updateSettings(
        (cur) => cur.copyWith(
          defaultProviderId: defaultProviderId.isEmpty ? cur.defaultProviderId : defaultProviderId,
          defaultModel: defaultModel.isEmpty ? '未配置' : defaultModel,
          defaultReasoning: defaultReasoning.isEmpty ? 'medium' : defaultReasoning,
          quickModel: quickModel,
        ),
      );
    } catch (err) {
      debugPrint('[LiveBackendService] _syncServerSettings failed: $err');
    }
  }

  /// Updates the default inference selection via `PATCH /api/v0/server-settings/inference`.
  Future<void> patchInferenceSettings({
    required String providerId,
    required String modelId,
    required String reasoning,
  }) async {
    if (!controller.isLive || controller.isEnterprise) return;
    await ffi.apiRequest(
      method: 'PATCH',
      apiPath: '/api/v0/server-settings/inference',
      bodyJson: jsonEncode(<String, Object?>{
        'providerId': providerId,
        'modelId': modelId,
        'reasoning': reasoning,
      }),
    );
    await _syncServerSettings();
  }

  /// Runs a real connectivity check via `POST /api/v0/server-settings/inference/test`.
  Future<({bool ok, int? latencyMs, String message})> testInferenceConnection({
    String? providerId,
    String? modelId,
    String? reasoning,
  }) async {
    final sw = Stopwatch()..start();
    try {
      final raw = await ffi.apiRequest(
        method: 'POST',
        apiPath: '/api/v0/server-settings/inference/test',
        bodyJson: jsonEncode(<String, Object?>{
          if (providerId != null && providerId.isNotEmpty) 'providerId': providerId,
          if (modelId != null && modelId.isNotEmpty) 'modelId': modelId,
          if (reasoning != null && reasoning.isNotEmpty) 'reasoning': reasoning,
        }),
      );
      sw.stop();
      final decoded = jsonDecode(raw);
      if (decoded is Map) {
        final ok = decoded['ok'] != false && decoded['level'] != 'fail';
        final latency = (decoded['latencyMs'] as num?)?.toInt() ?? sw.elapsedMilliseconds;
        final msg = (decoded['detail'] ?? decoded['message'] ?? '').toString().trim();
        return (ok: ok, latencyMs: latency, message: msg);
      }
      return (ok: true, latencyMs: sw.elapsedMilliseconds, message: '');
    } on ffi_err.MobileError catch (err) {
      sw.stop();
      final msg = err.userMessageZh.trim().isNotEmpty ? err.userMessageZh.trim() : err.userMessageEn.trim();
      return (ok: false, latencyMs: sw.elapsedMilliseconds, message: msg.isNotEmpty ? msg : err.code);
    } catch (err) {
      sw.stop();
      return (ok: false, latencyMs: sw.elapsedMilliseconds, message: err.toString());
    }
  }

  /// Connects a preset or custom provider via `POST /api/v0/inference-providers`.
  Future<void> addInferenceProvider({
    String? presetId,
    required String name,
    String? apiFormat,
    String? baseUrl,
    String? apiKey,
    bool noAuth = false,
  }) async {
    if (!controller.isLive || controller.isEnterprise) return;
    await ffi.apiRequest(
      method: 'POST',
      apiPath: '/api/v0/inference-providers',
      bodyJson: jsonEncode(<String, Object?>{
        if (presetId != null && presetId.isNotEmpty) 'presetId': presetId,
        'name': name,
        if (apiFormat != null && apiFormat.isNotEmpty) 'apiFormat': apiFormat,
        if (baseUrl != null && baseUrl.trim().isNotEmpty) 'baseUrl': baseUrl.trim(),
        if (apiKey != null && apiKey.trim().isNotEmpty) 'apiKey': apiKey.trim(),
        'noAuth': noAuth,
      }),
    );
    await _syncServerSettings();
  }

  Future<Map<String, dynamic>?> fetchImageGenerationSettings() async {
    if (!controller.isLive || controller.isEnterprise) return null;
    final raw = await ffi.apiRequest(method: 'GET', apiPath: '/api/v0/server-settings/image-generation');
    final decoded = jsonDecode(raw);
    if (decoded is! Map<String, dynamic>) return null;
    final model = decoded['model'];
    final hasModel = model is Map && (model['modelId']?.toString().isNotEmpty ?? false);
    final enabled = decoded['enabled'] is bool ? decoded['enabled'] == true : hasModel;
    final label = model is Map ? (model['modelId']?.toString() ?? '') : '';
    controller.updateSettings(
      (cur) => cur.copyWith(
        imageGenerationEnabled: enabled,
        imageGenerationModelLabel: label.isEmpty ? null : label,
        clearImageGenerationModelLabel: label.isEmpty,
      ),
    );
    return decoded;
  }

  Future<Map<String, dynamic>?> putImageGenerationSettings({
    bool? enabled,
    Map<String, Object?>? model,
    Map<String, Object?>? editModel,
    int? maxCallsPerTurn,
  }) async {
    if (!controller.isLive || controller.isEnterprise) return null;
    final raw = await ffi.apiRequest(
      method: 'PUT',
      apiPath: '/api/v0/server-settings/image-generation',
      bodyJson: jsonEncode(<String, Object?>{
        if (enabled != null) 'enabled': enabled,
        'model': model,
        'editModel': editModel,
        'maxCallsPerTurn': maxCallsPerTurn,
      }),
    );
    await _syncImageGenSettings();
    final decoded = jsonDecode(raw);
    return decoded is Map<String, dynamic> ? decoded : null;
  }

  Future<List<Map<String, dynamic>>> fetchImageGenerationModels(String providerId) async {
    if (!controller.isLive || controller.isEnterprise || providerId.trim().isEmpty) {
      return const <Map<String, dynamic>>[];
    }
    final raw = await ffi.apiRequest(
      method: 'GET',
      apiPath: '/api/v0/server-settings/image-generation/models?providerId=${Uri.encodeQueryComponent(providerId)}',
    );
    final decoded = jsonDecode(raw);
    if (decoded is! Map<String, dynamic>) return const <Map<String, dynamic>>[];
    final models = decoded['models'];
    if (models is! List) return const <Map<String, dynamic>>[];
    return models.whereType<Map>().map((e) => Map<String, dynamic>.from(e)).toList(growable: false);
  }

  Future<Map<String, dynamic>?> testImageGeneration({
    required String providerId,
    required String modelId,
    required String mode,
  }) async {
    if (!controller.isLive || controller.isEnterprise) return null;
    final raw = await ffi.apiRequest(
      method: 'POST',
      apiPath: '/api/v0/server-settings/image-generation/test',
      bodyJson: jsonEncode(<String, Object?>{
        'mode': mode,
        'model': <String, Object?>{'providerId': providerId, 'modelId': modelId},
      }),
    );
    final decoded = jsonDecode(raw);
    return decoded is Map<String, dynamic> ? decoded : null;
  }

  Future<void> _syncImageGenSettings() async {
    if (controller.isEnterprise) return;
    try {
      await fetchImageGenerationSettings();
    } catch (_) {}
  }

  Future<Map<String, dynamic>?> fetchVoiceSettings() async {
    if (!controller.isLive || controller.isEnterprise) return null;
    final raw = await ffi.apiRequest(method: 'GET', apiPath: '/api/v0/server-settings/voice');
    final decoded = jsonDecode(raw);
    if (decoded is! Map<String, dynamic>) return null;
    final enabled = decoded['enabled'] == true;
    final mode = (decoded['realtimeMode'] ?? 'auto').toString();
    final provider = (decoded['defaultProvider'] ?? '').toString();
    final label = !enabled ? null : (provider.isNotEmpty ? '$provider · $mode' : mode);
    controller.updateSettings(
      (cur) => cur.copyWith(realtimeVoiceEnabled: enabled, realtimeVoiceLabel: label),
    );
    return decoded;
  }

  Future<Map<String, dynamic>?> putVoiceSettings(Map<String, Object?> patch) async {
    if (!controller.isLive || controller.isEnterprise) return null;
    final raw = await ffi.apiRequest(
      method: 'PUT',
      apiPath: '/api/v0/server-settings/voice',
      bodyJson: jsonEncode(patch),
    );
    await _syncVoiceSettings();
    final decoded = jsonDecode(raw);
    return decoded is Map<String, dynamic> ? decoded : null;
  }

  Future<void> _syncVoiceSettings() async {
    if (controller.isEnterprise) return;
    try {
      await fetchVoiceSettings();
    } catch (_) {}
  }

  void _applyWebProvidersSummary(Map<String, dynamic> decoded) {
    final searchOrder =
        (decoded['search'] is Map ? (decoded['search']['providers'] as List?) : null) ?? const <dynamic>[];
    final fetchOrder = (decoded['fetch'] is Map ? (decoded['fetch']['providers'] as List?) : null) ?? const <dynamic>[];
    final searchConfigured = (decoded['searchProviders'] as List? ?? const <dynamic>[])
        .whereType<Map>()
        .where((e) => e['hasApiKey'] == true || e['secretSaved'] == true)
        .map((e) => (e['provider'] ?? e['id'] ?? '').toString())
        .where((s) => s.isNotEmpty);
    final fetchConfigured = (decoded['fetchProviders'] as List? ?? const <dynamic>[])
        .whereType<Map>()
        .where((e) => e['hasApiKey'] == true || e['secretSaved'] == true)
        .map((e) => (e['provider'] ?? e['id'] ?? '').toString())
        .where((s) => s.isNotEmpty);
    final unique = <String>{
      ...searchOrder.map((e) => e.toString()).where((s) => s.isNotEmpty),
      ...fetchOrder.map((e) => e.toString()).where((s) => s.isNotEmpty),
      ...searchConfigured,
      ...fetchConfigured,
    };
    controller.updateSettings((cur) => cur.copyWith(webSearchProviders: unique.length));
  }

  Future<Map<String, dynamic>?> fetchWebProviders() async {
    if (!controller.isLive) return null;
    final raw = await ffi.apiRequest(method: 'GET', apiPath: '/api/v0/server-settings/web-providers');
    final decoded = jsonDecode(raw);
    if (decoded is! Map<String, dynamic>) return null;
    _applyWebProvidersSummary(decoded);
    return decoded;
  }

  Future<Map<String, dynamic>?> patchWebProviders({
    Map<String, Object?>? search,
    Map<String, Object?>? fetch,
    List<Map<String, Object?>>? keys,
  }) async {
    if (!controller.isLive || controller.isEnterprise) return null;
    final raw = await ffi.apiRequest(
      method: 'PATCH',
      apiPath: '/api/v0/server-settings/web-providers',
      bodyJson: jsonEncode(<String, Object?>{
        if (search != null) 'search': search,
        if (fetch != null) 'fetch': fetch,
        if (keys != null && keys.isNotEmpty) 'keys': keys,
      }),
    );
    final decoded = jsonDecode(raw);
    if (decoded is Map<String, dynamic>) {
      _applyWebProvidersSummary(decoded);
      return decoded;
    }
    return null;
  }

  Future<Map<String, dynamic>?> checkWebProvider({
    required String tool,
    required String provider,
  }) async {
    if (!controller.isLive || controller.isEnterprise) return null;
    await ffi.apiRequest(
      method: 'POST',
      apiPath: '/api/v0/server-settings/web-providers/check',
      bodyJson: jsonEncode(<String, Object?>{
        'tool': tool,
        'provider': provider,
      }),
    );
    return fetchWebProviders();
  }

  Future<void> _syncWebProviders() async {
    try {
      await fetchWebProviders();
    } catch (_) {}
  }

  Future<Map<String, dynamic>?> fetchTaskSettings() async {
    if (!controller.isLive) return null;
    final raw = await ffi.apiRequest(method: 'GET', apiPath: '/api/v0/server-settings/tasks');
    final decoded = jsonDecode(raw);
    return decoded is Map<String, dynamic> ? decoded : null;
  }

  Future<List<Map<String, dynamic>>> fetchBuiltinTools() async {
    if (!controller.isLive) return const <Map<String, dynamic>>[];
    final raw = await ffi.apiRequest(method: 'GET', apiPath: '/api/v0/server-settings/tasks/builtin-tools');
    final decoded = jsonDecode(raw);
    if (decoded is! Map<String, dynamic>) return const <Map<String, dynamic>>[];
    final tools = decoded['tools'];
    if (tools is! List) return const <Map<String, dynamic>>[];
    return tools.whereType<Map>().map((e) => Map<String, dynamic>.from(e)).toList(growable: false);
  }

  Future<Map<String, dynamic>?> patchTaskSettings(Map<String, Object?> config) async {
    if (!controller.isLive) return null;
    final raw = await ffi.apiRequest(
      method: 'PATCH',
      apiPath: '/api/v0/server-settings/tasks',
      bodyJson: jsonEncode(config),
    );
    final decoded = jsonDecode(raw);
    return decoded is Map<String, dynamic> ? decoded : null;
  }

  Future<Map<String, dynamic>?> fetchPluginToolCatalog() async {
    if (!controller.isLive) return null;
    final raw = await ffi.apiRequest(method: 'GET', apiPath: '/api/v0/plugins');
    final decoded = jsonDecode(raw);
    return decoded is Map<String, dynamic> ? decoded : null;
  }

  Future<Map<String, dynamic>?> updatePluginToolPolicy({
    required String toolId,
    String? approval,
    String? catalogMode,
  }) async {
    if (!controller.isLive || controller.isEnterprise) return null;
    if (catalogMode != null) {
      await ffi.apiRequest(
        method: 'PUT',
        apiPath: '/api/v0/plugins/tool-catalog/pin',
        bodyJson: jsonEncode(<String, Object?>{'toolId': toolId, 'mode': catalogMode}),
      );
    }
    if (approval != null) {
      await ffi.apiRequest(
        method: 'PUT',
        apiPath: '/api/v0/plugins/tool-catalog/permission',
        bodyJson: jsonEncode(<String, Object?>{'toolId': toolId, 'mode': approval}),
      );
    }
    return fetchPluginToolCatalog();
  }

  Future<Map<String, dynamic>?> updatePluginToolPoliciesBatch({
    required List<String> toolIds,
    String? approval,
    String? catalogMode,
  }) async {
    if (!controller.isLive || controller.isEnterprise) return null;
    final unique = toolIds.map((id) => id.trim()).where((id) => id.isNotEmpty).toSet().toList(growable: false);
    if (unique.isEmpty) return fetchPluginToolCatalog();
    if (catalogMode != null) {
      try {
        await ffi.apiRequest(
          method: 'PUT',
          apiPath: '/api/v0/plugins/tool-catalog/pins',
          bodyJson: jsonEncode(<String, Object?>{'toolIds': unique, 'mode': catalogMode}),
        );
      } catch (err) {
        if (_shouldFallbackToFeatureSettings(err)) {
          for (final toolId in unique) {
            await ffi.apiRequest(
              method: 'PUT',
              apiPath: '/api/v0/plugins/tool-catalog/pin',
              bodyJson: jsonEncode(<String, Object?>{'toolId': toolId, 'mode': catalogMode}),
            );
          }
        } else {
          rethrow;
        }
      }
    }
    if (approval != null) {
      try {
        await ffi.apiRequest(
          method: 'PUT',
          apiPath: '/api/v0/plugins/tool-catalog/permissions',
          bodyJson: jsonEncode(<String, Object?>{'toolIds': unique, 'mode': approval}),
        );
      } catch (err) {
        if (_shouldFallbackToFeatureSettings(err)) {
          for (final toolId in unique) {
            await ffi.apiRequest(
              method: 'PUT',
              apiPath: '/api/v0/plugins/tool-catalog/permission',
              bodyJson: jsonEncode(<String, Object?>{'toolId': toolId, 'mode': approval}),
            );
          }
        } else {
          rethrow;
        }
      }
    }
    return fetchPluginToolCatalog();
  }

  Future<Map<String, dynamic>?> resetPluginToolPolicies() async {
    if (!controller.isLive || controller.isEnterprise) return null;
    await ffi.apiRequest(method: 'POST', apiPath: '/api/v0/plugins/tool-catalog/reset');
    return fetchPluginToolCatalog();
  }

  Future<Map<String, dynamic>?> fetchNotificationPreferences() async {
    final generation = ++_notificationGeneration;
    final scope = controller.activeSpace?.id;
    if (!controller.isLive) return null;
    final raw = await ffi.apiRequest(method: 'GET', apiPath: '/api/v0/notification-preferences');
    if (generation != _notificationGeneration || scope != controller.activeSpace?.id) return null;
    final decoded = jsonDecode(raw);
    if (decoded is! Map<String, dynamic>) return null;
    final smart = decoded['smartEnabled'] != false;
    final level = (decoded['botMessageLevel'] ?? 'every_message').toString();
    controller.updateSettings(
      (cur) => cur.copyWith(botNotifications: smart, botMessageNotifyLevel: level),
    );
    return decoded;
  }

  Future<Map<String, dynamic>?> patchNotificationPreferences({
    bool? smartEnabled,
    String? botMessageLevel,
  }) async {
    final generation = ++_notificationGeneration;
    final scope = controller.activeSpace?.id;
    if (!controller.isLive) return null;
    final body = <String, Object?>{
      if (smartEnabled != null) 'smartEnabled': smartEnabled,
      if (botMessageLevel != null) 'botMessageLevel': botMessageLevel,
    };
    final raw = await ffi.apiRequest(
      method: 'PATCH',
      apiPath: '/api/v0/notification-preferences',
      bodyJson: jsonEncode(body),
    );
    if (generation != _notificationGeneration || scope != controller.activeSpace?.id) return null;
    final decoded = jsonDecode(raw);
    if (decoded is Map<String, dynamic>) {
      controller.updateSettings(
        (cur) => cur.copyWith(
          botNotifications: decoded['smartEnabled'] != false,
          botMessageNotifyLevel: (decoded['botMessageLevel'] ?? cur.botMessageNotifyLevel).toString(),
        ),
      );
      return decoded;
    }
    return null;
  }

  Future<void> _syncNotificationPreferences() async {
    try {
      await fetchNotificationPreferences();
    } catch (_) {}
  }

  Future<Map<String, dynamic>?> fetchBrowserNetwork() async {
    if (!controller.isLive) return null;
    final raw = await ffi.apiRequest(method: 'GET', apiPath: '/api/v0/server-settings/browser-network');
    final decoded = jsonDecode(raw);
    if (decoded is! Map<String, dynamic>) return null;
    final mode = (decoded['mode'] ?? 'auto').toString().toLowerCase();
    final devices = (decoded['devices'] as List? ?? const <dynamic>[]).whereType<Map>();
    final activeHost = devices.any((d) => d['working'] == true || d['connected'] == true);
    final sharing = mode == 'host' || (mode == 'auto' && activeHost);
    controller.updateSettings((cur) => cur.copyWith(networkSharing: sharing));
    return decoded;
  }

  Future<Map<String, dynamic>?> patchBrowserNetwork({
    String? mode,
    int? expectedRevision,
  }) async {
    if (!controller.isLive) return null;
    final raw = await ffi.apiRequest(
      method: 'PATCH',
      apiPath: '/api/v0/server-settings/browser-network',
      bodyJson: jsonEncode(<String, Object?>{
        if (mode != null) 'mode': mode,
        if (expectedRevision != null) 'expectedRevision': expectedRevision,
      }),
    );
    final decoded = jsonDecode(raw);
    if (decoded is Map<String, dynamic>) {
      final updatedMode = (decoded['mode'] ?? 'auto').toString().toLowerCase();
      controller.updateSettings((cur) => cur.copyWith(networkSharing: updatedMode != 'direct'));
      return decoded;
    }
    return null;
  }

  Future<Map<String, dynamic>?> probeBrowserNetworkEgress() async {
    if (!controller.isLive) return null;
    final raw = await ffi.apiRequest(method: 'POST', apiPath: '/api/v0/server-settings/browser-network/egress');
    final decoded = jsonDecode(raw);
    return decoded is Map<String, dynamic> ? decoded : null;
  }

  Future<void> _syncBrowserNetwork() async {
    try {
      await fetchBrowserNetwork();
    } catch (_) {}
  }

  Future<void> _syncTimeZone() async {
    final generation = ++_zoneGeneration;
    final scope = controller.activeSpace?.id;
    try {
      final raw = await ffi.apiRequest(method: 'GET', apiPath: '/api/v0/time-zone');
      if (generation != _zoneGeneration || scope != controller.activeSpace?.id) return;
      final decoded = jsonDecode(raw);
      if (decoded is! Map<String, dynamic>) return;
      controller.automaticTimeZone = decoded['overrideTimeZone'] == null;
      final tz = (decoded['timeZone'] ??
              decoded['effectiveTimeZone'] ??
              decoded['overrideTimeZone'] ??
              decoded['detectedTimeZone'] ??
              '')
          .toString()
          .trim();
      if (tz.isNotEmpty) {
        final short = tz.contains('/') ? tz.split('/').last.replaceAll('_', ' ') : tz;
        controller.updateSettings(
          (cur) => cur.copyWith(timeZoneId: tz, timeZoneLabel: LocalizedText.same(short)),
        );
      }
    } catch (_) {}
  }

  /// Persists the selected IANA timezone via `PATCH /api/v0/time-zone`.
  Future<void> patchTimeZone(String overrideTimeZone, LocalizedText displayLabel) async {
    final generation = ++_zoneGeneration;
    final scope = controller.activeSpace?.id;
    if (!controller.isLive) return;
    final raw = await ffi.apiRequest(
      method: 'PATCH',
      apiPath: '/api/v0/time-zone',
      bodyJson: jsonEncode(<String, Object?>{'overrideTimeZone': overrideTimeZone.isEmpty ? null : overrideTimeZone}),
    );
    if (generation != _zoneGeneration || scope != controller.activeSpace?.id) return;
    final decoded = jsonDecode(raw);
    if (decoded is Map<String, dynamic>) {
      controller.automaticTimeZone = decoded['overrideTimeZone'] == null;
      final confirmed = (decoded['timeZone'] ?? overrideTimeZone).toString().trim();
      if (confirmed.isNotEmpty) {
        controller.updateSettings(
          (cur) => cur.copyWith(
              timeZoneId: confirmed,
              timeZoneLabel: overrideTimeZone.isEmpty ? LocalizedText.same(confirmed) : displayLabel),
        );
      }
    }
  }

  Future<Map<String, dynamic>?> fetchSystemUpdate() async {
    if (!controller.isLive) return null;
    try {
      final raw = await ffi.apiRequest(method: 'GET', apiPath: '/api/v0/system/update');
      final decoded = jsonDecode(raw);
      if (decoded is! Map<String, dynamic>) return null;
      final current = (decoded['currentVersion'] ?? '').toString().trim();
      final target = decoded['targetVersion']?.toString().trim();
      final channel = decoded['updateChannel']?.toString().trim();
      final hasUpdate = target != null && target.isNotEmpty && target != current;
      controller.updateSettings(
        (cur) => cur.copyWith(
          serverVersion: current.isNotEmpty ? current : cur.serverVersion,
          updateChannel: (channel == 'stable' || channel == 'beta') ? channel : cur.updateChannel,
          serverUpdateVersion: hasUpdate ? target : null,
          clearServerUpdateVersion: !hasUpdate,
          serverUpdating: decoded['status']?.toString() == 'updating',
        ),
      );
      return decoded;
    } catch (_) {
      return null;
    }
  }

  Future<Map<String, dynamic>?> fetchSystemVersion() async {
    if (!controller.isLive) return null;
    try {
      final raw = await ffi.apiRequest(method: 'GET', apiPath: '/api/v0/system/version');
      final decoded = jsonDecode(raw);
      if (decoded is! Map<String, dynamic>) return null;
      final release = (decoded['releaseVersion'] ?? decoded['version'] ?? '').toString().trim();
      final channel = decoded['updateChannel']?.toString().trim();
      if (release.isNotEmpty || (channel == 'stable' || channel == 'beta')) {
        controller.updateSettings(
          (cur) => cur.copyWith(
            serverVersion: release.isNotEmpty ? release : cur.serverVersion,
            updateChannel: (channel == 'stable' || channel == 'beta') ? channel : cur.updateChannel,
          ),
        );
      }
      return decoded;
    } catch (_) {
      return null;
    }
  }

  Future<Map<String, dynamic>?> triggerSystemUpdate({String? targetVersion}) async {
    if (!controller.isLive) return null;
    final body = targetVersion != null && targetVersion.trim().isNotEmpty
        ? jsonEncode(<String, dynamic>{'targetVersion': targetVersion.trim()})
        : jsonEncode(<String, dynamic>{});
    final raw = await ffi.apiRequest(
      method: 'POST',
      apiPath: '/api/v0/system/update',
      bodyJson: body,
    );
    final decoded = jsonDecode(raw);
    return decoded is Map<String, dynamic> ? decoded : null;
  }

  Future<List<Map<String, dynamic>>> fetchBusyBots() async {
    if (!controller.isLive) return const <Map<String, dynamic>>[];
    try {
      final raw = await ffi.apiRequest(method: 'GET', apiPath: '/api/v0/system/busy-bots');
      final decoded = jsonDecode(raw);
      if (decoded is Map<String, dynamic> && decoded['bots'] is List) {
        return (decoded['bots'] as List)
            .whereType<Map>()
            .map((e) => Map<String, dynamic>.from(e))
            .toList(growable: false);
      }
      return const <Map<String, dynamic>>[];
    } catch (_) {
      return const <Map<String, dynamic>>[];
    }
  }

  Future<void> stopBot(String botId) async {
    if (!controller.isLive || botId.trim().isEmpty) return;
    await ffi.apiRequest(
      method: 'POST',
      apiPath: '/api/v0/bots/${Uri.encodeComponent(botId.trim())}/stop',
    );
  }

  Future<void> _syncSystemVersion() async {
    try {
      final raw = await ffi.apiRequest(method: 'GET', apiPath: '/api/v0/system/version');
      final decoded = jsonDecode(raw);
      if (decoded is! Map<String, dynamic>) return;
      final release = (decoded['releaseVersion'] ?? decoded['version'] ?? '').toString();
      final channel = decoded['updateChannel']?.toString();
      if (release.isNotEmpty || (channel == 'stable' || channel == 'beta')) {
        controller.updateSettings(
          (cur) => cur.copyWith(
            serverVersion: release.isNotEmpty ? release : cur.serverVersion,
            updateChannel: (channel == 'stable' || channel == 'beta') ? channel : cur.updateChannel,
            clearServerUpdateVersion: true,
          ),
        );
      }
      await fetchSystemUpdate();
    } catch (_) {}
  }

  Future<void> setUpdateChannel(String channel) async {
    if (channel != 'stable' && channel != 'beta') return;
    final raw = await ffi.apiRequest(
      method: 'PUT',
      apiPath: '/api/v0/system/update-channel',
      bodyJson: jsonEncode(<String, dynamic>{'channel': channel}),
    );
    final decoded = jsonDecode(raw);
    final confirmed = (decoded is Map && (decoded['updateChannel'] == 'beta' || decoded['updateChannel'] == 'stable'))
        ? decoded['updateChannel'].toString()
        : (decoded is Map && (decoded['channel'] == 'beta' || decoded['channel'] == 'stable')
            ? decoded['channel'].toString()
            : channel);
    controller.updateSettings((cur) => cur.copyWith(updateChannel: confirmed));
  }

  Future<void> refreshTokenUsage({PersonalUsagePeriod? activePeriod}) => _syncTokenUsage(activePeriod: activePeriod);

  /// Fetches 4-dimensional personal token usage details for a specific period (`today`, `7d`, `30d`, `current_month`, `all`).
  /// Personal space only; enterprise spaces strictly use the 8-field read-only summary endpoint.
  Future<PersonalTokenUsageDetails?> fetchTokenUsageDetails(PersonalUsagePeriod period) async {
    if (!controller.isLive || controller.isEnterprise) return null;
    final tzOffset = DateTime.now().timeZoneOffset.inMinutes;
    final raw = await ffi.apiRequest(
      method: 'GET',
      apiPath: '/api/v0/workspace/token-usage/details?period=${period.apiValue}&tzOffsetMinutes=$tzOffset',
    );
    final decoded = jsonDecode(raw);
    if (decoded is! Map) return null;
    final parsed = PersonalTokenUsageDetails.fromJson(decoded, fallbackPeriod: period);
    final cur = controller.tokenUsage;
    final nextMap = Map<PersonalUsagePeriod, PersonalTokenUsageDetails>.of(cur.detailsByPeriod)..[period] = parsed;
    List<int>? nextDaily;
    if (period == PersonalUsagePeriod.currentMonth && parsed.byPeriod.isNotEmpty) {
      nextDaily = <int>[for (final b in parsed.byPeriod) b.totalTokens ?? 0];
    }
    controller.applyTokenUsage(
      cur.copyWith(
        monthTotal: period == PersonalUsagePeriod.currentMonth ? parsed.summary.totalTokens : null,
        today: period == PersonalUsagePeriod.today ? parsed.summary.totalTokens : null,
        thisWeek: period == PersonalUsagePeriod.last7d ? parsed.summary.totalTokens : null,
        dailyTotals: nextDaily,
        detailsByPeriod: nextMap,
      ),
    );
    if (period == PersonalUsagePeriod.currentMonth) {
      controller.updateSettings((s) => s.copyWith(tokenThisMonthLabel: _formatTokenCount(parsed.summary.totalTokens)));
    }
    return parsed;
  }

  Future<void> _syncTokenUsage({PersonalUsagePeriod? activePeriod}) async {
    try {
      int? monthTotal;
      int? todayTokens;
      int? weekTokens;
      int? inputTokens;
      int? outputTokens;
      int? invocationCount;
      int? knownInvocationCount;
      int? unknownInvocationCount;
      String? status;
      String? windowLabel;
      String? updatedAt;
      List<int> dailyTotals = const <int>[];
      final detailsByPeriod = <PersonalUsagePeriod, PersonalTokenUsageDetails>{
        if (!controller.isEnterprise) ...controller.tokenUsage.detailsByPeriod,
      };

      final summaryRaw = await ffi.apiRequest(method: 'GET', apiPath: '/api/v0/workspace/token-usage?window=30d');
      final summaryDecoded = jsonDecode(summaryRaw);
      if (summaryDecoded is Map) {
        status = _nonEmptyString(summaryDecoded['status']);
        windowLabel = _nonEmptyString(summaryDecoded['windowLabel']);
        updatedAt = _nonEmptyString(summaryDecoded['updatedAt']);
        final rawTotal = summaryDecoded['totalTokens'] ?? summaryDecoded['monthTotalTokens'];
        if (rawTotal is num) monthTotal = rawTotal.toInt();
        final rawIn = summaryDecoded['inputTokens'];
        if (rawIn is num) inputTokens = rawIn.toInt();
        final rawOut = summaryDecoded['outputTokens'];
        if (rawOut is num) outputTokens = rawOut.toInt();
        final rawCalls = summaryDecoded['invocationCount'];
        if (rawCalls is num) invocationCount = rawCalls.toInt();
        final rawKnown = summaryDecoded['knownInvocationCount'];
        if (rawKnown is num) knownInvocationCount = rawKnown.toInt();
        final rawUnknown = summaryDecoded['unknownInvocationCount'];
        if (rawUnknown is num) unknownInvocationCount = rawUnknown.toInt();
        final rawToday = summaryDecoded['todayTokens'];
        if (rawToday is num) todayTokens = rawToday.toInt();
        final rawWeek = summaryDecoded['weekTokens'];
        if (rawWeek is num) weekTokens = rawWeek.toInt();
      }

      if (!controller.isEnterprise) {
        final tzOffset = DateTime.now().timeZoneOffset.inMinutes;
        final periodsToFetch = <PersonalUsagePeriod>{
          PersonalUsagePeriod.currentMonth,
          PersonalUsagePeriod.today,
          PersonalUsagePeriod.last7d,
          if (activePeriod != null) activePeriod,
        }.toList(growable: false);

        final results = await Future.wait<String?>(<Future<String?>>[
          for (final period in periodsToFetch)
            ffi
                .apiRequest(
                  method: 'GET',
                  apiPath: '/api/v0/workspace/token-usage/details?period=${period.apiValue}&tzOffsetMinutes=$tzOffset',
                )
                .catchError((_) => ''),
        ]);

        for (var i = 0; i < periodsToFetch.length; i++) {
          final raw = results[i];
          if (raw == null || raw.isEmpty) continue;
          final decoded = jsonDecode(raw);
          if (decoded is! Map) continue;
          final period = periodsToFetch[i];
          final parsed = PersonalTokenUsageDetails.fromJson(decoded, fallbackPeriod: period);
          detailsByPeriod[period] = parsed;
          if (period == PersonalUsagePeriod.currentMonth) {
            if (parsed.summary.totalTokens != null) monthTotal = parsed.summary.totalTokens;
            if (parsed.summary.inputTokens != null) inputTokens = parsed.summary.inputTokens;
            if (parsed.summary.outputTokens != null) outputTokens = parsed.summary.outputTokens;
            invocationCount = parsed.summary.invocationCount;
            knownInvocationCount = parsed.summary.knownInvocationCount;
            unknownInvocationCount = parsed.summary.unknownInvocationCount;
            status = parsed.resolvedStatus;
            final parsedDaily = <int>[for (final b in parsed.byPeriod) b.totalTokens ?? 0];
            if (parsedDaily.isNotEmpty) {
              dailyTotals = parsedDaily;
            }
          } else if (period == PersonalUsagePeriod.today && parsed.summary.totalTokens != null) {
            todayTokens = parsed.summary.totalTokens;
          } else if (period == PersonalUsagePeriod.last7d && parsed.summary.totalTokens != null) {
            weekTokens = parsed.summary.totalTokens;
          }
        }
      }

      controller.applyTokenUsage(
        TokenUsageSummary(
          monthTotal: monthTotal,
          dailyTotals: dailyTotals,
          today: todayTokens,
          thisWeek: weekTokens,
          lastMonth: null,
          status: status,
          inputTokens: inputTokens,
          outputTokens: outputTokens,
          invocationCount: invocationCount,
          knownInvocationCount: knownInvocationCount,
          unknownInvocationCount: unknownInvocationCount,
          windowLabel: windowLabel,
          updatedAt: updatedAt,
          detailsByPeriod:
              controller.isEnterprise ? const <PersonalUsagePeriod, PersonalTokenUsageDetails>{} : detailsByPeriod,
        ),
      );
      controller.updateSettings((cur) => cur.copyWith(tokenThisMonthLabel: _formatTokenCount(monthTotal)));
    } catch (err) {
      debugPrint('[LiveBackendService] _syncTokenUsage failed: $err');
    }
  }

  /// Fetches real calendar ICS feeds (`GET /api/v0/calendar/feeds`).
  Future<List<Map<String, dynamic>>> listCalendarFeeds() async {
    if (!controller.isLive) return const <Map<String, dynamic>>[];
    final raw = await ffi.apiRequest(method: 'GET', apiPath: '/api/v0/calendar/feeds');
    final decoded = jsonDecode(raw);
    final list = decoded is Map ? (decoded['feeds'] as List? ?? const <dynamic>[]) : const <dynamic>[];
    return list.whereType<Map>().map((m) => Map<String, dynamic>.from(m)).toList();
  }

  /// Creates a real read-only ICS feed (`POST /api/v0/calendar/feeds`).
  Future<Map<String, dynamic>?> createCalendarFeed(String name) async {
    if (!controller.isLive) return null;
    final raw = await ffi.apiRequest(
      method: 'POST',
      apiPath: '/api/v0/calendar/feeds',
      bodyJson: jsonEncode(<String, Object?>{'name': name, 'includeLinks': true}),
    );
    final decoded = jsonDecode(raw);
    return decoded is Map<String, dynamic> ? decoded : null;
  }

  /// Revokes a calendar ICS feed (`DELETE /api/v0/calendar/feeds/{id}`).
  Future<void> deleteCalendarFeed(String feedId) async {
    if (!controller.isLive) return;
    await ffi.apiRequest(
      method: 'DELETE',
      apiPath: '/api/v0/calendar/feeds/${Uri.encodeComponent(feedId)}',
    );
  }

  /// Fetches real CalDAV sync accounts (`GET /api/v0/calendar/sync-accounts`).
  Future<List<Map<String, dynamic>>> listCalendarSyncAccounts() async {
    if (!controller.isLive) return const <Map<String, dynamic>>[];
    final raw = await ffi.apiRequest(method: 'GET', apiPath: '/api/v0/calendar/sync-accounts');
    final decoded = jsonDecode(raw);
    final list = decoded is Map ? (decoded['accounts'] as List? ?? const <dynamic>[]) : const <dynamic>[];
    return list.whereType<Map>().map((m) => Map<String, dynamic>.from(m)).toList();
  }

  /// Refreshes the in-app schedule projection (`GET /api/v0/schedule`).
  Future<void> refreshSchedule() => _syncSchedule();

  /// Creates a real CalDAV sync account (`POST /api/v0/calendar/sync-accounts`).
  Future<Map<String, dynamic>?> createCalendarSyncAccount({
    required String label,
    bool writable = true,
    List<String>? kinds,
  }) async {
    if (!controller.isLive) return null;
    final raw = await ffi.apiRequest(
      method: 'POST',
      apiPath: '/api/v0/calendar/sync-accounts',
      bodyJson: jsonEncode(<String, Object?>{
        'label': label,
        'includeTasks': true,
        'writable': writable,
        'includeLinks': true,
        if (kinds != null) 'kinds': kinds,
      }),
    );
    final decoded = jsonDecode(raw);
    return decoded is Map<String, dynamic> ? decoded : null;
  }

  /// Updates an existing CalDAV sync account (`PATCH /api/v0/calendar/sync-accounts/{id}`).
  Future<void> patchCalendarSyncAccount(
    String accountId, {
    List<String>? kinds,
    bool? writable,
    String? label,
  }) async {
    if (!controller.isLive) return;
    final body = <String, Object?>{
      if (kinds != null) 'kinds': kinds,
      if (writable != null) 'writable': writable,
      if (label != null) 'label': label,
    };
    if (body.isEmpty) return;
    await ffi.apiRequest(
      method: 'PATCH',
      apiPath: '/api/v0/calendar/sync-accounts/${Uri.encodeComponent(accountId)}',
      bodyJson: jsonEncode(body),
    );
  }

  /// Deletes a CalDAV sync account (`DELETE /api/v0/calendar/sync-accounts/{id}`).
  Future<void> deleteCalendarSyncAccount(String accountId) async {
    if (!controller.isLive) return;
    await ffi.apiRequest(
      method: 'DELETE',
      apiPath: '/api/v0/calendar/sync-accounts/${Uri.encodeComponent(accountId)}',
    );
  }

  static String _formatTokenCount(int? count) {
    if (count == null) return '—';
    if (count >= 1000000) return '${(count / 1000000).toStringAsFixed(1)}M';
    if (count >= 1000) return '${(count / 1000).toStringAsFixed(1)}K';
    return '$count';
  }

  static LibraryKind _parseLibraryKind(String? extension, String mime) {
    if (mime.startsWith('image/')) return LibraryKind.image;
    if (mime.startsWith('video/')) return LibraryKind.video;
    return switch (extension) {
      'pdf' => LibraryKind.pdf,
      'xlsx' || 'csv' || 'tsv' => LibraryKind.xlsx,
      'pptx' => LibraryKind.pptx,
      'docx' => LibraryKind.docx,
      'json' => LibraryKind.json,
      'mp4' || 'mov' || 'webm' || 'mkv' || 'm4v' || 'avi' || '3gp' => LibraryKind.video,
      'png' || 'jpg' || 'jpeg' || 'gif' || 'webp' || 'bmp' || 'avif' || 'heic' || 'tif' || 'tiff' => LibraryKind.image,
      _ => LibraryKind.note,
    };
  }

  static LocalizedText _formatIsoShort(String? iso) {
    if (iso == null || iso.isEmpty) return const LocalizedText('刚刚', 'Now');
    final dt = DateTime.tryParse(iso)?.toLocal();
    if (dt == null) return LocalizedText.same(iso);
    final now = DateTime.now();
    if (dt.year == now.year && dt.month == now.month && dt.day == now.day) {
      return LocalizedText.same('${dt.hour.toString().padLeft(2, '0')}:${dt.minute.toString().padLeft(2, '0')}');
    }
    return LocalizedText.same('${dt.month}/${dt.day}');
  }

  @override
  void dispose() {
    nativeCalendarSync.dispose();
    unawaited(ChatDraftStore.instance.flush());
    unawaited(stopLiveStreams());
    super.dispose();
  }
}

/// One proposed add/retire operation from a pending review-mode dream.
@immutable
class LiveDreamProposal {
  const LiveDreamProposal({
    required this.id,
    required this.action,
    required this.fact,
    this.tier,
    this.reason,
  });

  final String id;
  final String action;
  final String fact;
  final String? tier;
  final String? reason;
}

/// Summary of a historical dream run returned by `GET /api/v0/bots/{id}/dreams`.
@immutable
class LiveDreamSummary {
  const LiveDreamSummary({
    required this.id,
    required this.status,
    this.review,
    this.summary,
    this.operationCount = 0,
    required this.startedAt,
  });

  final String id;
  final String status;
  final String? review;
  final String? summary;
  final int operationCount;
  final LocalizedText startedAt;
}

/// Combined live memory curation config & dream review state for a bot.
@immutable
class LiveMemoryCurationState {
  const LiveMemoryCurationState({
    this.enabled = false,
    this.reviewMode = true,
    this.scheduleTime,
    this.lastStatus,
    this.pendingDreamId,
    this.pendingProposals = const <LiveDreamProposal>[],
    this.recentDreams = const <LiveDreamSummary>[],
  });

  final bool enabled;
  final bool reviewMode;
  final String? scheduleTime;
  final String? lastStatus;
  final String? pendingDreamId;
  final List<LiveDreamProposal> pendingProposals;
  final List<LiveDreamSummary> recentDreams;
}

/// Real Rust Core FFI implementation of [SignInDelegate] wired into [SignInScreen].
class FfiSignInDelegate implements SignInDelegate {
  const FfiSignInDelegate(this.service);

  final LiveBackendService service;

  @override
  ConnectionMode get connectionMode => ConnectionMode.liveBackend;

  static String formatMobileError(Object err) {
    if (err is ffi_err.MobileError) {
      final msg = err.userMessageZh.trim().isNotEmpty ? err.userMessageZh.trim() : err.userMessageEn.trim();
      final detail = err.diagnosticContext?.trim();
      if (detail != null && detail.isNotEmpty && !msg.contains(detail)) {
        return '$msg（$detail）';
      }
      return msg.isNotEmpty ? msg : err.code;
    }
    return err.toString();
  }

  @override
  Future<ServerProbeResult> probe(String url, {required bool enterprise}) async {
    try {
      await service.ensureCoreReady();
      final raw = await ffi.probeServer(
        serverUrl: url.trim(),
        spaceKind: enterprise ? ffi_types.MobileSpaceKind.enterprise : ffi_types.MobileSpaceKind.personal,
      );
      final map = jsonDecode(raw) as Map<String, dynamic>;
      final spaceObj = map['space'] is Map ? map['space'] as Map : null;
      final enterpriseId = (map['enterpriseId'] ?? spaceObj?['enterpriseId'])?.toString().trim();
      final enterpriseName = (map['enterpriseName'] ?? spaceObj?['enterpriseName'])?.toString().trim();
      final normalizedUrl = url.trim().replaceAll(RegExp(r'/+$'), '');
      if (enterprise &&
          ((enterpriseId != null && enterpriseId.isNotEmpty) ||
              (enterpriseName != null && enterpriseName.isNotEmpty))) {
        service._probedEnterpriseMeta[normalizedUrl] = (
          enterpriseId: (enterpriseId != null && enterpriseId.isNotEmpty) ? enterpriseId : null,
          enterpriseName: (enterpriseName != null && enterpriseName.isNotEmpty) ? enterpriseName : null,
        );
      }
      final branding = enterprise ? EnterpriseBrandingProfile.tryParse(map['branding']) : null;
      return ServerProbeResult(
        ok: true,
        serverVersion: (map['version'] ?? map['serverVersion'] ?? 'live').toString(),
        enterpriseName: (enterpriseName != null && enterpriseName.isNotEmpty) ? enterpriseName : null,
        branding: branding,
      );
    } catch (err) {
      return ServerProbeResult(ok: false, error: formatMobileError(err));
    }
  }

  @override
  Future<SignInResult> signIn({
    required String url,
    required String username,
    required String password,
    required bool enterprise,
    String? inviteCode,
  }) async {
    try {
      await service.ensureCoreReady();
      final trimmedUrl = url.trim();
      final probedMeta = enterprise
          ? service._probedEnterpriseMeta[trimmedUrl.replaceAll(RegExp(r'/+$'), '')]
          : null;
      final session = await ffi.signIn(
        req: ffi_types.SignInRequest(
          serverUrl: trimmedUrl,
          username: username.trim(),
          password: password,
          spaceKind: enterprise ? ffi_types.MobileSpaceKind.enterprise : ffi_types.MobileSpaceKind.personal,
          enterpriseId: probedMeta?.enterpriseId,
          enterpriseName: probedMeta?.enterpriseName,
        ),
      );
      await service.onSignedIn(session);
      return SignInResult(
        user: AppUser(
          id: session.userId,
          displayName: session.displayName ?? session.username ?? session.userId,
          username: session.username ?? session.userId,
        ),
        needsAiSetup: false,
      );
    } catch (err) {
      return SignInResult(error: formatMobileError(err));
    }
  }

  @override
  Future<bool> testAiProvider({required String provider, required String apiKey}) async {
    try {
      await ffi.apiRequest(
        method: 'POST',
        apiPath: '/api/v0/server-settings/inference/test',
        bodyJson: jsonEncode(<String, Object?>{'provider': provider, 'apiKey': apiKey}),
      );
      return true;
    } catch (_) {
      return false;
    }
  }
}
