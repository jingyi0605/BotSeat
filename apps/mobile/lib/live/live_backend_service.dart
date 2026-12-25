import 'dart:async';
import 'dart:convert';
import 'dart:typed_data';

import 'package:flutter/widgets.dart';

import '../bridge/api.dart' as ffi;
import '../bridge/rust_loader.dart';
import '../bridge/types.dart' as ffi_types;
import '../design_system/design_system.dart';
import '../features/auth/sign_in_screen.dart';
import '../features/outbox/outbox_store.dart' as ui_outbox;
import '../l10n/app_strings.dart';
import '../state/app_state.dart';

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

  static LiveBackendService? maybeOf(AppController controller) => _attached[controller];

  final AppController controller;

  bool _coreReady = false;
  ffi_types.SyncState _syncState = ffi_types.SyncState.hydratingCache;
  String? _lastError;
  String? _activeChannelId;
  final Set<String> _avatarInFlight = <String>{};

  StreamSubscription<ffi_types.ProjectionDelta>? _projSub;
  StreamSubscription<ffi_types.SpacePolicySnapshot>? _policySub;
  Timer? _refreshDebounce;

  bool get coreReady => _coreReady;
  ffi_types.SyncState get syncState => _syncState;
  String? get lastError => _lastError;

  /// Ensures `botseat_mobile_ffi` is initialized via hardware Keychain/Keystore.
  Future<ffi_types.MobileHandshake> ensureCoreReady() async {
    final hs = await BotSeatRustLoader.bootstrapCore();
    _coreReady = true;
    notifyListeners();
    return hs;
  }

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
      unawaited(_hydrateAndStream());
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
  }

  /// Called immediately after `POST /api/v0/auth/login` succeeds via Rust Core.
  Future<void> onSignedIn(ffi_types.MobileSpaceSession session) async {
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
    await syncActiveSpace();
    await startLiveStreams();
  }

  /// Pulls `GET /api/v0/client-bootstrap`, sidebar layout (pins + custom
  /// sections), group memberships, avatars, and all real settings/counts.
  Future<void> syncActiveSpace() async {
    try {
      _syncState = ffi_types.SyncState.bootstrapping;
      _lastError = null;
      notifyListeners();

      final snap = await ffi.bootstrapActiveSpace();
      _applyBootstrapJson(snap);

      // Hydrate sidebar layout, group members, secondary panels, and real settings concurrently.
      await Future.wait<void>(<Future<void>>[
        _syncSidebarLayout(),
        _syncGroups(),
        _syncNeedsMe(),
        _syncOutcomes(),
        _syncSchedule(),
        _syncLibrary(),
        _syncPlugins(),
        _syncRoutines(),
        _syncServerSettings(),
        _syncImageGenSettings(),
        _syncWebProviders(),
        _syncTimeZone(),
        _syncSystemVersion(),
        _syncTokenUsage(),
        syncOutboxFromCore(),
      ]);

      // Fetch real uploaded bot & channel avatars in the background without blocking UI.
      unawaited(_prefetchAvatars());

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
        (delta) {
          _syncState = delta.syncState;
          notifyListeners();
          if (delta.syncState == ffi_types.SyncState.authRequired) {
            _lastError = 'Session expired (401)';
            notifyListeners();
            return;
          }
          if (delta.topic == 'snapshot.required') {
            _scheduleRefresh(full: true);
          } else if (delta.topic.startsWith('message.') ||
              delta.topic.startsWith('channel.') ||
              delta.topic.startsWith('run.') ||
              delta.topic.startsWith('bot.') ||
              delta.topic.startsWith('sidebar.') ||
              delta.topic.startsWith('outcome.')) {
            _scheduleRefresh(
              full: delta.topic.startsWith('outcome.') ||
                  delta.topic.startsWith('bot.') ||
                  delta.topic.startsWith('sidebar.'),
            );
          }
        },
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

  void _scheduleRefresh({required bool full}) {
    _refreshDebounce?.cancel();
    _refreshDebounce = Timer(const Duration(milliseconds: 250), () async {
      if (full) {
        await syncActiveSpace();
      } else {
        final active = _activeChannelId;
        if (active != null) {
          await loadChannelHistory(active);
        }
        await _syncNeedsMe();
        await syncOutboxFromCore();
      }
    });
  }

  /// Loads live message history (`GET /api/v0/channels/{id}/history`) into [AppController].
  Future<void> loadChannelHistory(String channelId) async {
    _activeChannelId = channelId;
    if (!controller.isLive) return;
    try {
      final raw = await ffi.apiRequest(
        method: 'GET',
        apiPath: '/api/v0/channels/$channelId/history?limit=100',
      );
      final parsed = jsonDecode(raw);
      final list = parsed is Map<String, dynamic>
          ? (parsed['messages'] as List? ?? const <dynamic>[])
          : (parsed is List ? parsed : const <dynamic>[]);
      final mapped = <ChatMessage>[];
      for (final item in list.whereType<Map<String, dynamic>>()) {
        final id = (item['id'] ?? '').toString();
        final content = (item['content'] ?? item['text'] ?? '').toString();
        final senderType = (item['senderKind'] ?? item['senderType'] ?? item['role'] ?? 'assistant').toString().toLowerCase();
        final role = switch (senderType) {
          'user' || 'human' => ChatRole.user,
          'tool' => ChatRole.tool,
          'system' => ChatRole.system,
          _ => ChatRole.assistant,
        };
        if (id.isEmpty && content.isEmpty) continue;
        mapped.add(
          ChatMessage(
            id: id.isEmpty ? 'srv-${mapped.length}' : id,
            conversationId: channelId,
            role: role,
            kind: role == ChatRole.tool ? ChatBlockKind.toolSummary : ChatBlockKind.text,
            text: LocalizedText.same(content),
          ),
        );
      }
      controller.applyMessages(channelId, mapped);
    } catch (err) {
      debugPrint('[LiveBackendService] loadChannelHistory($channelId) failed: $err');
    }
  }

  void clearActiveChannel(String channelId) {
    if (_activeChannelId == channelId) _activeChannelId = null;
  }

  /// Sends a user message via Rust Core's durable UUIDv7 outbox & immediate POST.
  Future<ffi_types.OutboxMessageEntry?> sendLiveMessage({
    required String channelId,
    required String text,
    String? replyToMessageId,
    bool offlineOnly = false,
  }) async {
    final trimmed = text.trim();
    if (trimmed.isEmpty) return null;
    controller.sendMessage(channelId, trimmed);
    try {
      final entry = await ffi.sendMessageOptimistic(
        req: ffi_types.SendMessageRequest(
          channelId: channelId,
          content: trimmed,
          attachmentRefs: const <ffi_types.LocalAttachmentRef>[],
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
    if (!controller.isLive) return;
    try {
      await ffi.apiRequest(method: 'POST', apiPath: '/api/v0/channels/$channelId/read');
    } catch (_) {}
  }

  Future<void> saveDraftToCore(String channelId, String text) async {
    if (!controller.isLive || !_coreReady) return;
    try {
      await ffi.saveDraft(
        channelId: channelId,
        draft: ffi_types.DraftPayload(
          text: text,
          attachments: const <ffi_types.LocalAttachmentRef>[],
          isFork: false,
          updatedAtMs: DateTime.now().millisecondsSinceEpoch,
        ),
      );
    } catch (_) {}
  }

  Future<String?> loadDraftFromCore(String channelId) async {
    if (!controller.isLive || !_coreReady) return null;
    try {
      final d = await ffi.loadDraft(channelId: channelId);
      return d?.text;
    } catch (_) {
      return null;
    }
  }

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

  Future<void> switchSpace(String partitionKey) async {
    if (!_coreReady) {
      controller.switchSpace(partitionKey);
      return;
    }
    try {
      await stopLiveStreams();
      final session = await ffi.switchSavedSpace(partitionKey: partitionKey);
      controller.switchSpace(session.spacePartitionKey);
      if (session.hasToken) {
        controller.setConnectionMode(ConnectionMode.liveBackend);
        await syncActiveSpace();
        await startLiveStreams();
      }
    } catch (err) {
      debugPrint('[LiveBackendService] switchSpace fallback: $err');
      controller.switchSpace(partitionKey);
    }
  }

  Future<void> signOutActive({bool wipeLocal = false}) async {
    final activeId = controller.activeSpace?.id;
    await stopLiveStreams();
    if (_coreReady && activeId != null && controller.isLive) {
      try {
        await ffi.signOut(partitionKey: activeId, wipeLocal: wipeLocal);
      } catch (err) {
        debugPrint('[LiveBackendService] signOut error: $err');
      }
    }
    controller.signOut();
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
              : const LocalizedText('个人空间', 'Personal'),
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

  void _applyBootstrapJson(ffi_types.BootstrapSnapshot snap) {
    final root = jsonDecode(snap.rawJson);
    if (root is! Map<String, dynamic>) return;

    final workspace = root['workspace'] as Map<String, dynamic>? ?? const <String, dynamic>{};
    final uid = (workspace['userId'] ?? snap.userId).toString();
    final uname = (workspace['username'] ?? snap.username ?? uid).toString();
    if (uid.isNotEmpty) {
      controller.signIn(
        user: AppUser(id: uid, displayName: uname, username: uname),
        serverUrl: controller.activeSpace?.serverUrl ?? controller.serverUrl,
        mode: ConnectionMode.liveBackend,
      );
    }

    final spaceCtx = root['spaceContext'] as Map<String, dynamic>? ?? const <String, dynamic>{};
    final policyState = (spaceCtx['policyState'] ?? 'active').toString().toLowerCase();
    controller.setEnterpriseFailClosed(policyState == 'paused' || policyState == 'blocked');

    // Real active runs determine which bots are actually working right now.
    final activeRunsRaw = (root['activeRuns'] as List? ?? const <dynamic>[]).whereType<Map<String, dynamic>>();
    final runningBotIds = <String>{};
    final tasks = <ActiveTask>[];
    for (final run in activeRunsRaw) {
      final bid = run['botId']?.toString() ?? '';
      final status = (run['status'] ?? 'running').toString().toLowerCase();
      if (bid.isNotEmpty && (status == 'running' || status == 'queued')) {
        runningBotIds.add(bid);
        tasks.add(
          ActiveTask(
            id: (run['id'] ?? 'run-${tasks.length}').toString(),
            botId: bid,
            title: LocalizedText.same((run['origin'] ?? '后台任务').toString()),
            detail: LocalizedText.same(status == 'queued' ? '排队等待执行' : '正在运行中'),
            queued: status == 'queued',
          ),
        );
      }
    }
    controller.applyTasks(tasks);

    final botsRaw = (root['bots'] as List? ?? const <dynamic>[]).whereType<Map<String, dynamic>>();
    final dmToBot = <String, String>{};
    final bots = <BotProfile>[];
    var colorIdx = 0;
    for (final b in botsRaw) {
      final id = (b['id'] ?? '').toString();
      if (id.isEmpty) continue;
      final dmId = b['dmChannelId']?.toString();
      if (dmId != null && dmId.isNotEmpty) dmToBot[dmId] = id;
      final name = (b['name'] ?? 'Bot').toString();
      final desc = (b['description'] ?? b['title'] ?? '').toString();
      final status = (b['status'] ?? '').toString().toLowerCase();
      final colorRaw = b['color']?.toString();
      final iconRaw = b['icon']?.toString();
      final avatarUrl = b['hasAvatar'] == true ? b['avatarUrl']?.toString() : null;
      final color = colorRaw != null && colorRaw.isNotEmpty
          ? BotAvatarColorX.parse(colorRaw)
          : BotAvatarColor.values[colorIdx % BotAvatarColor.values.length];
      final shape = _parseShape(iconRaw, colorIdx);
      colorIdx++;
      bots.add(
        BotProfile(
          id: id,
          name: LocalizedText.same(name),
          avatar: BotAvatarSpec(color, shape),
          description: LocalizedText.same(desc.isEmpty ? name : desc),
          roleTag: b['title'] is String && (b['title'] as String).isNotEmpty
              ? LocalizedText.same(b['title'] as String)
              : null,
          pinned: false,
          working: runningBotIds.contains(id) || status == 'working' || status == 'running',
          model: b['model']?.toString() ?? '',
          avatarUrl: avatarUrl,
          dmChannelId: dmId,
        ),
      );
    }
    controller.applyBots(bots);

    final latestByChannel = <String, String>{};
    final latestRaw = root['latestMessages'];
    if (latestRaw is Map) {
      latestRaw.forEach((k, v) {
        if (v is Map && v['content'] != null) {
          latestByChannel[k.toString()] = v['content'].toString();
        }
      });
    } else if (latestRaw is List) {
      for (final m in latestRaw.whereType<Map>()) {
        final cid = m['channelId']?.toString();
        final content = m['content']?.toString();
        if (cid != null && content != null) latestByChannel[cid] = content;
      }
    }

    final channelsRaw = (root['channels'] as List? ?? const <dynamic>[]).whereType<Map<String, dynamic>>();
    final conversations = <ConversationSummary>[];
    for (final c in channelsRaw) {
      final id = (c['id'] ?? '').toString();
      if (id.isEmpty) continue;
      final kind = (c['kind'] ?? 'bot_dm').toString();
      final name = (c['name'] ?? '').toString();
      final channelAvatarUrl = c['hasAvatar'] == true ? c['avatarUrl']?.toString() : null;
      final memberBotIds = <String>[];
      if (dmToBot.containsKey(id)) {
        memberBotIds.add(dmToBot[id]!);
      } else if (c['botIds'] is List) {
        memberBotIds.addAll((c['botIds'] as List).map((e) => e.toString()));
      } else if (bots.isNotEmpty) {
        memberBotIds.add(bots.first.id);
      }
      final isGroupChannel = kind == 'group';
      final botObj = !isGroupChannel && memberBotIds.isNotEmpty ? controller.botById(memberBotIds.first) : null;
      final displayTitle = name.isNotEmpty ? name : (botObj?.name.zh ?? id);
      final preview = latestByChannel[id] ?? (c['description']?.toString() ?? '');
      conversations.add(
        ConversationSummary(
          id: id,
          title: LocalizedText.same(displayTitle),
          botIds: memberBotIds,
          lastMessage: LocalizedText.same(preview.isEmpty ? '点击开始对话' : preview),
          timeLabel: _formatIsoShort(c['updatedAt']?.toString()),
          section: kind == 'life' ? ConversationSection.life : ConversationSection.work,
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

  /// Syncs real pinned bots, custom sections, and channel-to-section mapping
  /// from `GET /api/v0/settings/sidebar`.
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

  Future<void> _syncNeedsMe() async {
    try {
      final raw = await ffi.apiRequest(method: 'GET', apiPath: '/api/v0/needs-me');
      final decoded = jsonDecode(raw);
      final list = decoded is Map
          ? (decoded['items'] as List? ?? decoded['queue'] as List? ?? const <dynamic>[])
          : (decoded is List ? decoded : const <dynamic>[]);
      final items = <NeedsMeItem>[
        for (final m in list.whereType<Map>())
          NeedsMeItem(
            id: (m['id'] ?? '').toString(),
            kind: _parseNeedsMeKind((m['kind'] ?? m['type'] ?? m['zone'] ?? '').toString()),
            title: LocalizedText.same((m['title'] ?? m['summary'] ?? '待处理项').toString()),
            meta: LocalizedText.same((m['detail'] ?? m['meta'] ?? m['botName'] ?? '').toString()),
            botId: m['botId']?.toString(),
          ),
      ];
      controller.applyNeedsMe(items);
    } catch (_) {
      // Never leave stale demo needs-me items when live server returns error/empty.
      controller.applyNeedsMe(const <NeedsMeItem>[]);
    }
  }

  Future<void> _syncOutcomes() async {
    try {
      final raw = await ffi.apiRequest(method: 'GET', apiPath: '/api/v0/outcomes');
      final decoded = jsonDecode(raw);
      final list = decoded is Map
          ? (decoded['outcomes'] as List? ?? decoded['items'] as List? ?? const <dynamic>[])
          : (decoded is List ? decoded : const <dynamic>[]);
      final outcomes = <OutcomeSummary>[
        for (final o in list.whereType<Map>())
          OutcomeSummary(
            id: (o['id'] ?? '').toString(),
            title: LocalizedText.same((o['title'] ?? '未命名目标').toString()),
            status: LocalizedText.same((o['status'] ?? 'running').toString()),
            stepsDone: (o['completedSteps'] as num?)?.toInt() ?? 0,
            stepsTotal: ((o['totalSteps'] as num?)?.toInt() ?? 1).clamp(1, 99),
            due: _formatIsoShort(o['dueAt']?.toString()),
            botId: o['botId']?.toString(),
          ),
      ];
      controller.applyOutcomes(
        outcomes,
        OutcomeStats(
          needsMe: controller.needsMeCount,
          inProgress: outcomes.length,
          dueThisWeek: outcomes.length,
          doneThisWeek: 0,
        ),
      );
    } catch (_) {}
  }

  Future<void> _syncSchedule() async {
    try {
      final raw = await ffi.apiRequest(method: 'GET', apiPath: '/api/v0/schedule');
      final decoded = jsonDecode(raw);
      final list = decoded is Map
          ? (decoded['items'] as List? ?? decoded['events'] as List? ?? const <dynamic>[])
          : (decoded is List ? decoded : const <dynamic>[]);
      final events = <CalendarEvent>[];
      for (final e in list.whereType<Map>()) {
        final dt = DateTime.tryParse((e['startAt'] ?? e['dueAt'] ?? e['date'] ?? '').toString()) ?? DateTime.now();
        events.add(
          CalendarEvent(
            id: (e['id'] ?? 'ev-${events.length}').toString(),
            date: dt,
            title: LocalizedText.same((e['title'] ?? '日程').toString()),
            kind: CalendarEventKind.goalDue,
            meta: LocalizedText.same((e['kind'] ?? e['source'] ?? '').toString()),
            botId: e['botId']?.toString(),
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
      final entries = <LibraryEntry>[
        for (final e in list.whereType<Map>())
          LibraryEntry(
            id: (e['id'] ?? '').toString(),
            title: LocalizedText.same((e['title'] ?? e['fileName'] ?? '文件').toString()),
            kind: _parseLibraryKind((e['fileName'] ?? e['title'] ?? '').toString()),
            meta: LocalizedText.same((e['sourceLabel'] ?? e['mimeType'] ?? '').toString()),
            botId: e['botId']?.toString(),
            pinned: e['pinned'] == true,
          ),
      ];
      controller.applyLibrary(entries);
    } catch (_) {}
  }

  Future<void> _syncPlugins() async {
    try {
      final raw = await ffi.apiRequest(method: 'GET', apiPath: '/api/v0/plugins');
      final decoded = jsonDecode(raw);
      final list = decoded is Map
          ? (decoded['plugins'] as List? ?? decoded['items'] as List? ?? const <dynamic>[])
          : (decoded is List ? decoded : const <dynamic>[]);
      final plugins = <PluginItem>[
        for (final p in list.whereType<Map>())
          PluginItem(
            id: (p['key'] ?? p['id'] ?? '').toString(),
            name: LocalizedText.same((p['name'] ?? p['key'] ?? 'Plugin').toString()),
            description: LocalizedText.same((p['description'] ?? '').toString()),
            category: LocalizedText.same((p['category'] ?? 'Tools').toString()),
            state: p['installed'] == true
                ? (p['connected'] == true ? PluginConnectionState.connected : PluginConnectionState.installed)
                : PluginConnectionState.notInstalled,
          ),
      ];
      controller.applyPlugins(plugins);
      controller.updateSettings(
        (cur) => cur.copyWith(
          installedPlugins: plugins.where((p) => p.state != PluginConnectionState.notInstalled).length,
        ),
      );
    } catch (_) {}
  }

  Future<void> _syncRoutines() async {
    try {
      final raw = await ffi.apiRequest(method: 'GET', apiPath: '/api/v0/routines');
      final decoded = jsonDecode(raw);
      final list = decoded is Map
          ? (decoded['routines'] as List? ?? decoded['items'] as List? ?? const <dynamic>[])
          : (decoded is List ? decoded : const <dynamic>[]);
      final routines = <RoutineItem>[
        for (final r in list.whereType<Map>())
          RoutineItem(
            id: (r['id'] ?? '').toString(),
            botId: (r['botId'] ?? '').toString(),
            title: LocalizedText.same((r['name'] ?? r['title'] ?? '例行任务').toString()),
            schedule: LocalizedText.same((r['cronExpr'] ?? r['schedule'] ?? '').toString()),
            enabled: r['paused'] != true && r['enabled'] != false,
          ),
      ];
      controller.applyRoutines(routines);
    } catch (_) {}
  }

  Future<void> _syncServerSettings() async {
    if (controller.isEnterprise) return;
    try {
      final raw = await ffi.apiRequest(method: 'GET', apiPath: '/api/v0/server-settings');
      final decoded = jsonDecode(raw);
      if (decoded is! Map<String, dynamic>) return;
      final inference = decoded['inference'] as Map<String, dynamic>?;
      final defaultModel = (inference?['modelId'] ?? inference?['model'] ?? '').toString();
      final quickModel = (inference?['quickModelId'] ?? inference?['fastModelId'] ?? '').toString();
      final providersRaw = (decoded['providers'] as List? ?? const <dynamic>[]).whereType<Map<String, dynamic>>();
      final providers = <ModelProviderSummary>[
        for (final p in providersRaw)
          if (p['connected'] == true || p['enabled'] == true)
            ModelProviderSummary(
              id: (p['id'] ?? '').toString(),
              name: (p['displayName'] ?? p['id'] ?? '').toString(),
              detail: LocalizedText.same((p['baseUrl'] ?? p['apiFormat'] ?? '').toString()),
              local: (p['authKind']?.toString() ?? '') == 'none',
            ),
      ];
      controller.applyProviders(providers);
      controller.updateSettings(
        (cur) => cur.copyWith(
          defaultModel: defaultModel.isEmpty ? '未配置' : defaultModel,
          quickModel: quickModel.isEmpty ? '—' : quickModel,
        ),
      );
    } catch (_) {}
  }

  Future<void> _syncImageGenSettings() async {
    if (controller.isEnterprise) return;
    try {
      final raw = await ffi.apiRequest(method: 'GET', apiPath: '/api/v0/server-settings/image-generation');
      final decoded = jsonDecode(raw);
      if (decoded is! Map<String, dynamic>) return;
      final enabled = decoded['model'] != null;
      controller.updateSettings((cur) => cur.copyWith(imageGenerationEnabled: enabled));
    } catch (_) {}
  }

  Future<void> _syncWebProviders() async {
    try {
      final raw = await ffi.apiRequest(method: 'GET', apiPath: '/api/v0/server-settings/web-providers');
      final decoded = jsonDecode(raw);
      if (decoded is! Map<String, dynamic>) return;
      final searchProviders = (decoded['search'] is Map ? (decoded['search']['providers'] as List?) : null) ??
          (decoded['searchProviders'] as List?) ??
          const <dynamic>[];
      final fetchProviders = (decoded['fetch'] is Map ? (decoded['fetch']['providers'] as List?) : null) ??
          (decoded['fetchProviders'] as List?) ??
          const <dynamic>[];
      final unique = <String>{
        ...searchProviders.map((e) => e.toString()),
        ...fetchProviders.map((e) => e.toString()),
      };
      controller.updateSettings((cur) => cur.copyWith(webSearchProviders: unique.length));
    } catch (_) {}
  }

  Future<void> _syncTimeZone() async {
    try {
      final raw = await ffi.apiRequest(method: 'GET', apiPath: '/api/v0/time-zone');
      final decoded = jsonDecode(raw);
      if (decoded is! Map<String, dynamic>) return;
      final tz = (decoded['effectiveTimeZone'] ??
              decoded['overrideTimeZone'] ??
              decoded['detectedTimeZone'] ??
              decoded['timeZone'] ??
              '')
          .toString();
      if (tz.isNotEmpty) {
        final short = tz.contains('/') ? tz.split('/').last : tz;
        controller.updateSettings(
          (cur) => cur.copyWith(timeZoneId: tz, timeZoneLabel: LocalizedText.same(short)),
        );
      }
    } catch (_) {}
  }

  Future<void> _syncSystemVersion() async {
    try {
      final raw = await ffi.apiRequest(method: 'GET', apiPath: '/api/v0/system/version');
      final decoded = jsonDecode(raw);
      if (decoded is! Map<String, dynamic>) return;
      final release = (decoded['releaseVersion'] ?? decoded['version'] ?? '').toString();
      if (release.isNotEmpty) {
        controller.updateSettings(
          (cur) => cur.copyWith(serverVersion: release, clearServerUpdateVersion: true),
        );
      }
    } catch (_) {}
  }

  Future<void> _syncTokenUsage() async {
    try {
      final raw = await ffi.apiRequest(method: 'GET', apiPath: '/api/v0/workspace/token-usage');
      final decoded = jsonDecode(raw);
      if (decoded is! Map) return;
      final monthly = (decoded['monthTotalTokens'] as num?)?.toInt() ?? (decoded['totalTokens'] as num?)?.toInt();
      final today = (decoded['todayTokens'] as num?)?.toInt();
      final week = (decoded['weekTokens'] as num?)?.toInt();
      final prev = (decoded['lastMonthTokens'] as num?)?.toInt();
      final dailyRaw = (decoded['dailyTotals'] as List? ?? const <dynamic>[])
          .whereType<num>()
          .map((n) => n.toInt())
          .toList();
      controller.applyTokenUsage(
        TokenUsageSummary(
          monthTotal: monthly,
          dailyTotals: dailyRaw,
          today: today,
          thisWeek: week,
          lastMonth: prev,
        ),
      );
      controller.updateSettings(
        (cur) => cur.copyWith(tokenThisMonthLabel: _formatTokenCount(monthly)),
      );
    } catch (_) {}
  }

  static String _formatTokenCount(int? count) {
    if (count == null) return '—';
    if (count >= 1000000) return '${(count / 1000000).toStringAsFixed(1)}M';
    if (count >= 1000) return '${(count / 1000).toStringAsFixed(1)}K';
    return '$count';
  }

  static BotAvatarShape _parseShape(String? raw, int fallbackIdx) {
    final s = (raw ?? '').toLowerCase();
    if (s.contains('bulb')) return BotAvatarShape.bulb;
    if (s.contains('visor')) return BotAvatarShape.visor;
    if (s.contains('round')) return BotAvatarShape.round;
    if (s.contains('square')) return BotAvatarShape.square;
    if (s.contains('capsule')) return BotAvatarShape.capsule;
    return BotAvatarShape.values[fallbackIdx % BotAvatarShape.values.length];
  }

  static NeedsMeKind _parseNeedsMeKind(String raw) {
    final s = raw.toLowerCase();
    if (s.contains('approv')) return NeedsMeKind.approval;
    if (s.contains('decis')) return NeedsMeKind.decision;
    if (s.contains('accept') || s.contains('review')) return NeedsMeKind.acceptance;
    return NeedsMeKind.todo;
  }

  static LibraryKind _parseLibraryKind(String name) {
    final lower = name.toLowerCase();
    if (lower.endsWith('.pdf')) return LibraryKind.pdf;
    if (lower.endsWith('.xlsx') || lower.endsWith('.csv')) return LibraryKind.xlsx;
    if (lower.endsWith('.pptx')) return LibraryKind.pptx;
    if (lower.endsWith('.docx')) return LibraryKind.docx;
    if (lower.endsWith('.json')) return LibraryKind.json;
    if (lower.endsWith('.mp4') || lower.endsWith('.mov')) return LibraryKind.video;
    if (lower.endsWith('.png') || lower.endsWith('.jpg') || lower.endsWith('.jpeg')) return LibraryKind.image;
    return LibraryKind.note;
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
    unawaited(stopLiveStreams());
    super.dispose();
  }
}

/// Real Rust Core FFI implementation of [SignInDelegate] wired into [SignInScreen].
class FfiSignInDelegate implements SignInDelegate {
  const FfiSignInDelegate(this.service);

  final LiveBackendService service;

  @override
  ConnectionMode get connectionMode => ConnectionMode.liveBackend;

  @override
  Future<ServerProbeResult> probe(String url, {required bool enterprise}) async {
    try {
      await service.ensureCoreReady();
      final raw = await ffi.probeServer(
        serverUrl: url.trim(),
        spaceKind: enterprise ? ffi_types.MobileSpaceKind.enterprise : ffi_types.MobileSpaceKind.personal,
      );
      final map = jsonDecode(raw) as Map<String, dynamic>;
      return ServerProbeResult(
        ok: true,
        serverVersion: (map['version'] ?? map['serverVersion'] ?? 'live').toString(),
        enterpriseName: map['enterpriseName']?.toString(),
      );
    } catch (err) {
      return ServerProbeResult(ok: false, error: err.toString());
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
      final session = await ffi.signIn(
        req: ffi_types.SignInRequest(
          serverUrl: url.trim(),
          username: username.trim(),
          password: password,
          spaceKind: enterprise ? ffi_types.MobileSpaceKind.enterprise : ffi_types.MobileSpaceKind.personal,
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
      return SignInResult(error: err.toString());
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
