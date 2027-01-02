import 'dart:async';
import 'dart:math' as math;

import 'package:botseat_mobile/design_system/design_system.dart';
import 'package:botseat_mobile/l10n/app_strings.dart';
import 'package:botseat_mobile/live/bot_activity.dart';
import 'package:botseat_mobile/live/live_backend_service.dart';
import 'package:botseat_mobile/router/app_routes.dart';
import 'package:botseat_mobile/state/app_state.dart';
import 'package:flutter/foundation.dart' show mapEquals;
import 'package:flutter/services.dart';
import 'package:flutter/widgets.dart';

import '../outbox/outbox_store.dart';
import '../rich_media/media_models.dart';
import '../settings/shell_kit.dart';
import '../tablet/tablet_popover_menu.dart';
import '../tablet/tablet_shell_controller.dart';
import 'a2a_exchange_sheet.dart';
import 'a2a_timeline.dart';
import 'activity_panel_sheet.dart';
import 'bot_thinking_slot.dart';
import 'chat_attachments.dart';
import 'chat_composer.dart';
import 'chat_state.dart';
import 'composer_media_bridge.dart';
import 'markdown_view.dart';
import 'message_blocks.dart';
import 'parallel_task_sheet.dart';
import 'rich_cards.dart';
import 'rich_content_blocks.dart';

/// `/chat/:id` — primary bot & group conversation canvas (`05-chat.html`,
/// `tasks.md` 3.3): floating top capsule bar, bottom-aligned reading flow with
/// streaming scroll-follow pause (`Spec 016.1`), presentation metrics/charts
/// (`Spec 016`), PDF/media cards (`Spec 018`), all 6 interactive rich cards
/// (including `process-secrets`), and adaptive Liquid Glass `ChatComposer`.
class ChatScreen extends StatefulWidget {
  const ChatScreen({
    super.key,
    required this.conversationId,
    this.draftStore,
    this.outboxStore,
    this.offlineMode = false,
    this.initialReply,
    this.mediaHooks,
    this.activityLoader,
    this.embeddedInShell = false,
    this.leadingAccessory,
    this.inspectorOpen = false,
    this.onToggleInspector,
    this.onOpenRunLog,
    this.onOpenPlugins,
  });

  final String conversationId;
  final ChatDraftStore? draftStore;
  final OutboxStore? outboxStore;
  final bool offlineMode;
  final ViewerReplyRequest? initialReply;
  final ChatMediaHooks? mediaHooks;

  /// Optional override for `GET /api/v0/channels/{id}/activity` (used by widget tests).
  final Future<List<ChannelActivityRun>> Function(String channelId)? activityLoader;

  /// True when hosted inside the desktop-style tablet workspace shell.
  final bool embeddedInShell;

  /// Optional left-side top bar control when embedded (e.g. collapsed sidebar toggle).
  final Widget? leadingAccessory;

  /// Whether the right inspector pane is currently open (highlights the toggle button).
  final bool inspectorOpen;

  /// Toggles the right inspector pane in tablet mode instead of pushing a fullscreen route.
  final VoidCallback? onToggleInspector;

  /// Opens run log inside the right inspector pane when embedded.
  final void Function(String botId, String? runId)? onOpenRunLog;

  /// Opens plugins section inside the tablet shell when embedded.
  final VoidCallback? onOpenPlugins;

  @override
  State<ChatScreen> createState() => _ChatScreenState();
}

class _ChatScreenState extends State<ChatScreen> {
  static const double _kAtBottomThreshold = 36;
  static const double _kScrollToBottomShowThreshold = 200;
  static const double _kScrollToBottomHideThreshold = 48;

  final ScrollController _scrollController = ScrollController();
  late String _activeChannelId = widget.conversationId;
  late String _activeDraftKey = widget.conversationId;
  String? _activeLegacyDraftKey;
  String? _originBotId;
  bool _activityPopoverExpanded = false;
  bool _taskHistoryExpanded = false;
  bool _creatingSideChat = false;
  String? _sessionError;
  QuotedReply? _quote;
  String? _selectedMessageId;
  ({String? peerId, String? peerName, bool closing})? _activeA2aExchange;
  bool _followStream = true;
  bool _showScrollToBottom = false;
  bool _animatingToBottom = false;
  bool _streaming = false;
  String _streamingText = '';
  Map<String, String> _livePreviews = const {};
  String? _previewScope;
  SimulatedStream? _simStream;
  LiveBackendService? _liveRef;
  TabletShellController? _shellRef;
  ChatMediaHooks? _cachedLiveHooks;
  LiveBackendService? _cachedHooksLive;
  String? _cachedHooksBotId;

  // Live channel activity runs (`GET /api/v0/channels/{id}/activity`, desktop parity).
  List<ChannelActivityRun> _activityRuns = const <ChannelActivityRun>[];
  Timer? _activityTimer;
  Timer? _activityFollowupTimer;
  Timer? _awaitingReplyTimer;
  Timer? _taskExpiryTimer;
  DateTime? _scheduledTaskExpiry;
  bool _awaitingReply = false;
  int _activityRequestId = 0;
  int _previousActiveRuns = 0;

  ChatMediaHooks _resolveMediaHooks(AppController controller, LiveBackendService? live, String? botId) {
    if (widget.mediaHooks != null) return widget.mediaHooks!;
    if (!controller.isLive || live == null) return ChatMediaHooks.simulated;
    if (_cachedLiveHooks == null || !identical(_cachedHooksLive, live) || _cachedHooksBotId != botId) {
      _cachedHooksLive = live;
      _cachedHooksBotId = botId;
      _cachedLiveHooks = ComposerMediaBridge.buildLiveHooks(live, botId: botId);
    }
    return _cachedLiveHooks!;
  }

  ChatDraftStore get _drafts => widget.draftStore ?? ChatDraftStore.instance;

  ({
    ConversationSummary? conv,
    SideChatSummary? sideChat,
    BotProfile? bot,
    bool isGroupChat,
    String? primaryDmChannelId,
    String draftKey,
    String? legacyDraftKey,
  }) _resolveSessionContext(AppController controller, [String? channelOverride]) {
    final channelId = channelOverride ?? _activeChannelId;
    final sideChat = controller.sideChatByChannelId(channelId);
    if (sideChat != null) {
      final bot = controller.botById(sideChat.botId);
      final primaryDm = bot?.dmChannelId ?? controller.conversationForBot(sideChat.botId)?.id;
      return (
        conv: null,
        sideChat: sideChat,
        bot: bot,
        isGroupChat: false,
        primaryDmChannelId: primaryDm,
        draftKey: resolveChatDraftKey(channelId: channelId, isSideChat: true),
        legacyDraftKey: null,
      );
    }
    final conv = controller.conversationById(channelId);
    final isGroup = conv?.isGroup ?? false;
    BotProfile? bot;
    if (!isGroup && conv != null && conv.botIds.isNotEmpty) {
      bot = controller.botById(conv.botIds.first);
    } else if (!isGroup && _originBotId != null) {
      bot = controller.botById(_originBotId!);
    }
    final primaryDm = isGroup ? null : (bot?.dmChannelId ?? controller.conversationForBot(bot?.id ?? '')?.id ?? channelId);
    final draftKey = resolveChatDraftKey(
      botId: bot?.id,
      channelId: channelId,
      isSideChat: false,
      isGroup: isGroup,
    );
    return (
      conv: conv,
      sideChat: null,
      bot: bot,
      isGroupChat: isGroup,
      primaryDmChannelId: primaryDm,
      draftKey: draftKey.isEmpty ? channelId : draftKey,
      legacyDraftKey: channelId,
    );
  }

  QuotedReply? _readDraftQuote(AppController controller, ChatDraftStore store) {
    final ctx = _resolveSessionContext(controller);
    final primary = store.read(ctx.draftKey);
    if (primary.quote != null) return primary.quote;
    if (ctx.legacyDraftKey != null && ctx.legacyDraftKey != ctx.draftKey) {
      return store.read(ctx.legacyDraftKey!).quote;
    }
    return null;
  }

  @override
  void initState() {
    super.initState();
    _activeChannelId = widget.conversationId;
    final initialReply = widget.initialReply;
    if (initialReply != null) {
      _quote = QuotedReply(
        messageId: 'library',
        author: initialReply.title,
        excerpt: initialReply.excerpt,
      );
    }
    _drafts.addListener(_handleDraftStoreChanged);
    _scrollController.addListener(_onScroll);
    WidgetsBinding.instance.addPostFrameCallback((_) async {
      if (!mounted) return;
      final controller = AppScope.read(context);
      final ctx = _resolveSessionContext(controller);
      _activeDraftKey = ctx.draftKey;
      _activeLegacyDraftKey = ctx.legacyDraftKey;
      _originBotId = ctx.bot?.id;
      if (initialReply != null) {
        final loaded = await _drafts.hydrate(ctx.draftKey);
        if (mounted) {
          final current = _drafts.read(ctx.draftKey);
          final mergedText = current.text.isNotEmpty ? current.text : loaded.text;
          final mergedAttachments =
              current.attachments.isNotEmpty ? current.attachments : loaded.attachments;
          _drafts.save(
            ctx.draftKey,
            ChatDraft(text: mergedText, quote: _quote, attachments: mergedAttachments),
            immediate: true,
          );
        }
      } else {
        final restoredQuote = _readDraftQuote(controller, _drafts);
        if (restoredQuote != null && mounted) {
          setState(() => _quote = restoredQuote);
        }
        unawaited(_drafts.hydrate(ctx.draftKey));
        if (ctx.legacyDraftKey != null && ctx.legacyDraftKey != ctx.draftKey) {
          unawaited(_drafts.hydrate(ctx.legacyDraftKey!));
        }
      }
      if (!mounted) return;
      if (ctx.sideChat != null) {
        controller.markSideChatRead(_activeChannelId);
        if (ctx.bot != null) controller.setActiveSideChat(ctx.bot!.id, _activeChannelId);
      } else {
        controller.markConversationRead(_activeChannelId);
        if (ctx.bot != null) controller.setActiveSideChat(ctx.bot!.id, null);
      }
      final live = LiveBackendService.maybeOf(controller);
      _liveRef = live;
      if (controller.isLive && live != null) {
        await live.loadChannelHistory(_activeChannelId);
        live.markChannelRead(_activeChannelId);
        if (ctx.bot != null && !ctx.isGroupChat) {
          if (!controller.tasksUnsupported) unawaited(live.fetchBotParallelTasks(ctx.bot!.id));
          if (!controller.sideChatsUnsupported) unawaited(live.fetchBotSideChats(ctx.bot!.id));
        }
      }
      _startActivityPolling();
      if (mounted) _scrollToBottom();
    });
  }

  @override
  void didUpdateWidget(ChatScreen oldWidget) {
    super.didUpdateWidget(oldWidget);
    final oldStore = oldWidget.draftStore ?? ChatDraftStore.instance;
    final newStore = _drafts;
    final storeChanged = !identical(oldStore, newStore);
    if (storeChanged) {
      oldStore.removeListener(_handleDraftStoreChanged);
      newStore.addListener(_handleDraftStoreChanged);
    }
    if (oldWidget.conversationId != widget.conversationId || storeChanged) {
      final controller = AppScope.read(context);
      unawaited(oldStore.flushChannel(_activeDraftKey));
      if (oldWidget.conversationId != widget.conversationId) {
        _activeChannelId = widget.conversationId;
        _activityPopoverExpanded = false;
        _taskHistoryExpanded = false;
        _sessionError = null;
        _activeA2aExchange = null;
      }
      final nextCtx = _resolveSessionContext(controller);
      _activeDraftKey = nextCtx.draftKey;
      _activeLegacyDraftKey = nextCtx.legacyDraftKey;
      _originBotId = nextCtx.bot?.id ?? _originBotId;
      _quote = _readDraftQuote(controller, newStore);
      unawaited(newStore.hydrate(nextCtx.draftKey));
      if (nextCtx.legacyDraftKey != null && nextCtx.legacyDraftKey != nextCtx.draftKey) {
        unawaited(newStore.hydrate(nextCtx.legacyDraftKey!));
      }
    }
    if (oldWidget.conversationId != widget.conversationId || oldWidget.activityLoader != widget.activityLoader) {
      _followStream = true;
      _showScrollToBottom = false;
      _animatingToBottom = false;
      _stopActivityPolling();
      _activityRuns = const <ChannelActivityRun>[];
      _livePreviews = const {};
      _previousActiveRuns = 0;
      _awaitingReply = false;
      WidgetsBinding.instance.addPostFrameCallback((_) {
        if (!mounted) return;
        final controller = AppScope.read(context);
        final ctx = _resolveSessionContext(controller);
        final live = LiveBackendService.maybeOf(controller);
        if (controller.isLive && live != null) {
          unawaited(live.loadChannelHistory(_activeChannelId));
          live.markChannelRead(_activeChannelId);
          if (ctx.bot != null && !ctx.isGroupChat) {
            if (!controller.tasksUnsupported) unawaited(live.fetchBotParallelTasks(ctx.bot!.id));
            if (!controller.sideChatsUnsupported) unawaited(live.fetchBotSideChats(ctx.bot!.id));
          }
        }
        _startActivityPolling();
        _scrollToBottom();
      });
    }
  }

  @override
  void dispose() {
    unawaited(_drafts.flushChannel(_activeDraftKey));
    _drafts.removeListener(_handleDraftStoreChanged);
    _stopActivityPolling();
    _taskExpiryTimer?.cancel();
    _taskExpiryTimer = null;
    _scheduledTaskExpiry = null;
    _liveRef?.clearActiveChannel(_activeChannelId);
    _shellRef?.setStopGenerationHandler(null);
    _simStream?.stop();
    _scrollController.removeListener(_onScroll);
    _scrollController.dispose();
    super.dispose();
  }

  void _handleDraftStoreChanged() {
    if (!mounted) return;
    QuotedReply? restoredQuote = _drafts.read(_activeDraftKey).quote;
    if (restoredQuote == null &&
        _activeLegacyDraftKey != null &&
        _activeLegacyDraftKey != _activeDraftKey) {
      restoredQuote = _drafts.read(_activeLegacyDraftKey!).quote;
    }
    if (_quote == null && restoredQuote != null) {
      setState(() => _quote = restoredQuote);
    }
  }

  void _collapseActivityPopover() {
    if (_activityPopoverExpanded && mounted) {
      setState(() => _activityPopoverExpanded = false);
    }
  }

  void _toggleActivityPopover() {
    playHaptic(HapticEffect.selection);
    setState(() {
      _activityPopoverExpanded = !_activityPopoverExpanded;
      _sessionError = null;
    });
  }

  static String? _deriveSideChatTitleFromText(String raw) {
    final clean = raw
        .replaceAll(RegExp(r'```[\s\S]*?```'), ' ')
        .replaceAll(RegExp(r'[#>*`_~\[\]()]'), ' ')
        .replaceAll(RegExp(r'\s+'), ' ')
        .trim();
    if (clean.isEmpty) return null;
    final chars = clean.characters;
    if (chars.length > 18) {
      return '${chars.take(18)}…';
    }
    return clean;
  }

  Future<void> _switchToSession({
    required BotProfile bot,
    required String targetChannelId,
    required bool isSideChat,
    bool reopenIfClosed = false,
  }) async {
    final controller = AppScope.read(context);
    final live = LiveBackendService.maybeOf(controller);
    if (isSideChat && reopenIfClosed) {
      final sc = controller.sideChatByChannelId(targetChannelId);
      if (sc != null && !sc.isOpen) {
        try {
          if (live != null) {
            await live.updateBotSideChat(bot.id, targetChannelId, isOpen: true);
          } else {
            controller.upsertBotSideChat(sc.copyWith(isOpen: true, updatedAt: DateTime.now().toUtc()));
          }
        } catch (err) {
          if (mounted) {
            setState(() => _sessionError = S.of(context).tr('打开临时会话失败，请重试', 'Failed to open session. Try again.'));
          }
          return;
        }
      }
    }
    if (!mounted) return;
    final prevDraftKey = _activeDraftKey;
    unawaited(_drafts.flushChannel(prevDraftKey));
    final changed = _activeChannelId != targetChannelId;
    final nextCtx = _resolveSessionContext(controller, targetChannelId);
    _activeDraftKey = nextCtx.draftKey;
    _activeLegacyDraftKey = nextCtx.legacyDraftKey;
    setState(() {
      _activeChannelId = targetChannelId;
      _activityPopoverExpanded = false;
      _sessionError = null;
      _activeA2aExchange = null;
      _quote = _readDraftQuote(controller, _drafts);
      if (changed) {
        _followStream = true;
        _showScrollToBottom = false;
        _animatingToBottom = false;
        _activityRuns = const <ChannelActivityRun>[];
        _livePreviews = const {};
        _previousActiveRuns = 0;
        _awaitingReply = false;
      }
    });
    controller.setActiveSideChat(bot.id, isSideChat ? targetChannelId : null);
    if (isSideChat) {
      controller.markSideChatRead(targetChannelId);
    } else {
      controller.markConversationRead(targetChannelId);
    }
    unawaited(_drafts.hydrate(nextCtx.draftKey));
    if (nextCtx.legacyDraftKey != null && nextCtx.legacyDraftKey != nextCtx.draftKey) {
      unawaited(_drafts.hydrate(nextCtx.legacyDraftKey!));
    }
    if (changed) {
      _stopActivityPolling();
      if (controller.isLive && live != null) {
        unawaited(live.loadChannelHistory(targetChannelId));
        live.markChannelRead(targetChannelId);
      }
      _startActivityPolling();
      WidgetsBinding.instance.addPostFrameCallback((_) {
        if (mounted) _scrollToBottom();
      });
    }
  }

  Future<void> _createAndOpenSideChat(
    BotProfile bot, {
    String? name,
    QuotedReply? initialQuote,
  }) async {
    if (_creatingSideChat) return;
    playHaptic(HapticEffect.lightTap);
    final controller = AppScope.read(context);
    final live = LiveBackendService.maybeOf(controller);
    final trimmedName = name?.trim();
    setState(() {
      _creatingSideChat = true;
      _sessionError = null;
    });
    try {
      final SideChatSummary created;
      if (live != null) {
        created = await live.createBotSideChat(
          bot.id,
          name: (trimmedName != null && trimmedName.isNotEmpty) ? trimmedName : null,
        );
      } else {
        final now = DateTime.now().toUtc();
        final idx = controller.sideChatsFor(bot.id).length + 1;
        created = SideChatSummary(
          channelId: 'side-${bot.id}-${now.microsecondsSinceEpoch}',
          botId: bot.id,
          name: (trimmedName != null && trimmedName.isNotEmpty)
              ? trimmedName
              : S.of(context).tr('临时会话 $idx', 'Temporary session $idx'),
          isOpen: true,
          createdAt: now,
          updatedAt: now,
        );
        controller.upsertBotSideChat(created);
      }
      if (initialQuote != null) {
        final sideDraftKey = resolveChatDraftKey(channelId: created.channelId, isSideChat: true);
        _drafts.save(
          sideDraftKey,
          ChatDraft(text: '', quote: initialQuote),
          immediate: true,
        );
      }
      if (!mounted) return;
      await _switchToSession(bot: bot, targetChannelId: created.channelId, isSideChat: true);
    } catch (_) {
      if (mounted) {
        setState(() => _sessionError = S.of(context).tr('新建临时会话失败，请重试', 'Failed to create temporary session. Try again.'));
      }
    } finally {
      if (mounted) setState(() => _creatingSideChat = false);
    }
  }

  Future<void> _deleteParallelTask(BotProfile bot, String taskId) async {
    final controller = AppScope.read(context);
    final live = LiveBackendService.maybeOf(controller);
    if (live != null) {
      await live.deleteBotParallelTask(bot.id, taskId);
    } else {
      controller.removeBotParallelTask(bot.id, taskId);
      _drafts.clear('task:$taskId');
    }
    if (!mounted) return;
    final remainingTasks = filterVisibleParallelTasks(controller.parallelTasksFor(bot.id));
    final remainingSideChats = controller.sideChatsFor(bot.id);
    if (remainingTasks.isEmpty && remainingSideChats.isEmpty) {
      _collapseActivityPopover();
    }
  }

  Future<void> _clearFinishedParallelTasks(BotProfile bot) async {
    final controller = AppScope.read(context);
    final live = LiveBackendService.maybeOf(controller);
    if (live != null) {
      await live.clearFinishedBotTasks(bot.id);
    } else {
      final finishedIds = controller
          .parallelTasksFor(bot.id)
          .where((t) => !t.isActive)
          .map((t) => t.id)
          .toList(growable: false);
      for (final id in finishedIds) {
        controller.removeBotParallelTask(bot.id, id);
        _drafts.clear('task:$id');
      }
    }
    if (!mounted) return;
    final remainingTasks = filterVisibleParallelTasks(controller.parallelTasksFor(bot.id));
    final remainingSideChats = controller.sideChatsFor(bot.id);
    if (remainingTasks.isEmpty && remainingSideChats.isEmpty) {
      _collapseActivityPopover();
    }
  }

  void _syncTaskExpiryTimer(List<BotTaskSummary> visibleTasks, DateTime now) {
    final nextExpiry = nextParallelTaskExpiry(visibleTasks, now: now);
    if (nextExpiry == _scheduledTaskExpiry) return;
    _taskExpiryTimer?.cancel();
    _taskExpiryTimer = null;
    _scheduledTaskExpiry = nextExpiry;
    if (nextExpiry == null) return;
    final remaining = nextExpiry.difference(now) + const Duration(milliseconds: 250);
    final delay = remaining.isNegative ? const Duration(milliseconds: 250) : remaining;
    _taskExpiryTimer = Timer(delay, () {
      _taskExpiryTimer = null;
      _scheduledTaskExpiry = null;
      if (!mounted) return;
      setState(() {
        final controller = AppScope.read(context);
        final ctx = _resolveSessionContext(controller);
        final bot = ctx.bot;
        final hasTasks = bot != null &&
            !ctx.isGroupChat &&
            !controller.tasksUnsupported &&
            filterVisibleParallelTasks(controller.parallelTasksFor(bot.id)).isNotEmpty;
        final hasSideChats = bot != null &&
            !ctx.isGroupChat &&
            !controller.sideChatsUnsupported &&
            controller.sideChatsFor(bot.id).isNotEmpty;
        if (!hasTasks && !hasSideChats) {
          _activityPopoverExpanded = false;
        }
      });
    });
  }

  void _stopActivityPolling() {
    _activityRequestId++;
    _activityTimer?.cancel();
    _activityTimer = null;
    _activityFollowupTimer?.cancel();
    _activityFollowupTimer = null;
    _awaitingReplyTimer?.cancel();
    _awaitingReplyTimer = null;
  }

  void _startActivityPolling() {
    if (!mounted) return;
    final controller = AppScope.read(context);
    final live = LiveBackendService.maybeOf(controller);
    if (widget.activityLoader == null && (!controller.isLive || live == null)) {
      return;
    }
    unawaited(_pollChannelActivity());
  }

  void _triggerImmediateActivityPoll() {
    _activityTimer?.cancel();
    _activityTimer = null;
    _activityFollowupTimer?.cancel();
    unawaited(_pollChannelActivity());
    _activityFollowupTimer = Timer(const Duration(milliseconds: 250), () {
      if (mounted) unawaited(_pollChannelActivity());
    });
  }

  bool _sameActivityRuns(List<ChannelActivityRun> a, List<ChannelActivityRun> b) {
    if (a.length != b.length) return false;
    for (var i = 0; i < a.length; i++) {
      if (a[i] != b[i]) return false;
    }
    return true;
  }

  Future<void> _pollChannelActivity() async {
    if (!mounted) return;
    final controller = AppScope.read(context);
    final live = LiveBackendService.maybeOf(controller);
    final loader = widget.activityLoader ?? (controller.isLive && live != null ? live.fetchChannelActivity : null);
    if (loader == null) return;

    final reqId = ++_activityRequestId;
    _activityTimer?.cancel();
    _activityTimer = null;
    final channelId = _activeChannelId;
    final scope = controller.activeSpace?.id;

    try {
      final fetched = await loader(channelId);
      if (!mounted ||
          reqId != _activityRequestId ||
          channelId != _activeChannelId ||
          scope != controller.activeSpace?.id) {
        return;
      }
      final active = fetched.where((r) => r.isActive).toList(growable: false);
      final dropped = active.length < _previousActiveRuns;
      _previousActiveRuns = active.length;
      if (active.isNotEmpty && _awaitingReply) {
        _awaitingReply = false;
        _awaitingReplyTimer?.cancel();
        _awaitingReplyTimer = null;
      }
      if (!_sameActivityRuns(_activityRuns, active)) {
        setState(() => _activityRuns = active);
      }
      if (controller.isLive && live != null) {
        final previews = await live.fetchReplyPreviews(channelId, active).catchError((Object _) => <String, String>{});
        if (!mounted || reqId != _activityRequestId || scope != controller.activeSpace?.id) return;
        if (!mapEquals(_livePreviews, previews) || _previewScope != scope) {
          setState(() {
            _previewScope = scope;
            _livePreviews = previews;
          });
          if (_followStream && previews.isNotEmpty) _scrollToBottom();
        }
      }
      if (dropped && controller.isLive && live != null) {
        unawaited(live.loadChannelHistory(channelId));
      }
    } catch (_) {
      // Activity polling is best-effort; retain last known runs.
    } finally {
      if (mounted && reqId == _activityRequestId) {
        final nextDelay = _previousActiveRuns > 0
            ? const Duration(milliseconds: 800)
            : (_awaitingReply ? const Duration(milliseconds: 300) : const Duration(milliseconds: 1500));
        _activityTimer = Timer(nextDelay, () {
          if (mounted && reqId == _activityRequestId) {
            unawaited(_pollChannelActivity());
          }
        });
      }
    }
  }

  void _onScroll() {
    if (_animatingToBottom || !_scrollController.hasClients) return;
    final pos = _scrollController.position;
    final distanceFromBottom = pos.pixels.clamp(0.0, double.infinity);
    final atBottom = distanceFromBottom < _kAtBottomThreshold;
    var nextFollow = _followStream;
    if ((_streaming || _livePreviews.isNotEmpty) && !atBottom && _followStream) {
      nextFollow = false;
    } else if (atBottom && !_followStream) {
      nextFollow = true;
    }
    var nextShow = _showScrollToBottom;
    if (distanceFromBottom >= _kScrollToBottomShowThreshold) {
      nextShow = true;
    } else if (distanceFromBottom <= _kScrollToBottomHideThreshold) {
      nextShow = false;
    }
    if (nextFollow != _followStream || nextShow != _showScrollToBottom) {
      setState(() {
        _followStream = nextFollow;
        _showScrollToBottom = nextShow;
      });
    }
  }

  void _scrollToBottom() {
    if (!_scrollController.hasClients) return;
    _scrollController.jumpTo(0);
  }

  void _jumpToBottom() {
    setState(() {
      _followStream = true;
      _showScrollToBottom = false;
    });
    if (!_scrollController.hasClients) return;
    if (GlassQualityScope.reduceMotionOf(context)) {
      _scrollController.jumpTo(0);
      return;
    }
    _animatingToBottom = true;
    _scrollController
        .animateTo(
      0,
      duration: const Duration(milliseconds: 260),
      curve: Curves.easeOutCubic,
    )
        .whenComplete(() {
      _animatingToBottom = false;
      if (mounted) _onScroll();
    });
  }

  Future<void> _showMessageActions(
    BuildContext context, {
    required String messageId,
    required String author,
    required String copyText,
    Offset? anchor,
  }) async {
    playHaptic(HapticEffect.mediumImpact);
    setState(() => _selectedMessageId = messageId);
    final controller = AppScope.read(context);
    final sessionCtx = _resolveSessionContext(controller);
    final canCreateSideChat = !sessionCtx.isGroupChat &&
        sessionCtx.bot != null &&
        !controller.sideChatsUnsupported &&
        !controller.enterpriseFailClosed;
    final s = S.of(context);
    final String? action;
    if (anchor != null && ResponsiveScope.of(context).isTablet) {
      action = await showAnchoredGlassMenu<String>(
        context: context,
        anchor: anchor,
        items: <AnchoredMenuItem<String>>[
          AnchoredMenuItem<String>(
            value: 'copy',
            icon: BotSeatIcons.copy,
            label: s.tr('复制文本', 'Copy text'),
          ),
          AnchoredMenuItem<String>(
            value: 'quote',
            icon: BotSeatIcons.message,
            label: s.tr('引用回复', 'Reply with quote'),
          ),
          if (canCreateSideChat)
            AnchoredMenuItem<String>(
              value: 'side_chat',
              icon: BotSeatIcons.messagePlus,
              label: s.createTemporarySession,
            ),
        ],
      );
    } else {
      action = await showLiquidGlassSheet<String>(
        context: context,
        detents: canCreateSideChat ? const <double>[0.38] : const <double>[0.32],
        builder: (sheetCtx) => ShellSheetBody(
          title: s.tr('消息操作', 'Message actions'),
          children: <Widget>[
            GroupedSection(
              children: <Widget>[
                GroupedRow(
                  key: const ValueKey<String>('chat-msg-action-copy'),
                  icon: BotSeatIcons.copy,
                  title: s.tr('复制文本', 'Copy text'),
                  onTap: () => Navigator.of(sheetCtx).pop('copy'),
                ),
                GroupedRow(
                  key: const ValueKey<String>('chat-msg-action-quote'),
                  icon: BotSeatIcons.message,
                  title: s.tr('引用回复', 'Reply with quote'),
                  onTap: () => Navigator.of(sheetCtx).pop('quote'),
                ),
                if (canCreateSideChat)
                  GroupedRow(
                    key: const ValueKey<String>('chat-msg-action-create-side-chat'),
                    icon: BotSeatIcons.messagePlus,
                    title: s.createTemporarySession,
                    onTap: () => Navigator.of(sheetCtx).pop('side_chat'),
                  ),
              ],
            ),
          ],
        ),
      );
    }
    if (!mounted) return;
    setState(() => _selectedMessageId = null);
    if (action == 'copy' && copyText.isNotEmpty) {
      await Clipboard.setData(ClipboardData(text: copyText));
      playHaptic(HapticEffect.lightTap);
    } else if (action == 'quote' && copyText.isNotEmpty) {
      setState(() => _quote = QuotedReply(messageId: messageId, author: author, excerpt: copyText));
    } else if (action == 'side_chat' && sessionCtx.bot != null) {
      final trimmedCopy = copyText.trim();
      final derivedTitle = _deriveSideChatTitleFromText(trimmedCopy);
      final quotedReply = trimmedCopy.isNotEmpty
          ? QuotedReply(messageId: messageId, author: author, excerpt: trimmedCopy)
          : null;
      unawaited(_createAndOpenSideChat(
        sessionCtx.bot!,
        name: derivedTitle,
        initialQuote: quotedReply,
      ));
    }
  }

  void _handleSend(AppController controller, ConversationSummary? conv, ComposerSubmission submission) {
    final s = S.of(context);
    final live = LiveBackendService.maybeOf(controller);
    final payloadText =
        submission.text.isEmpty ? submission.attachments.map((a) => a.name).join('\n') : submission.text;
    final outgoingAttachments = <Map<String, Object?>>[
      for (final a in submission.attachments)
        <String, Object?>{
          'id': a.id,
          'name': a.name,
          'mimeType': a.mimeType,
          'byteSize': a.byteSize,
          if (a.sha256 != null) 'sha256': a.sha256,
          if (a.bytes != null) 'bytes': a.bytes,
          if (a.source != null) 'source': a.source,
        },
    ];
    final outgoingReply = submission.quote == null
        ? null
        : <String, Object?>{
            'id': submission.quote!.messageId,
            'senderName': submission.quote!.author,
            'excerpt': submission.quote!.excerpt,
          };

    if (controller.isLive && live != null) {
      setState(() {
        _quote = null;
        _followStream = true;
        _showScrollToBottom = false;
        _awaitingReply = true;
      });
      _awaitingReplyTimer?.cancel();
      _awaitingReplyTimer = Timer(const Duration(seconds: 6), () {
        if (mounted) _awaitingReply = false;
      });
      unawaited(
        live
            .sendLiveMessage(
          channelId: _activeChannelId,
          text: submission.text,
          attachments: submission.attachments,
          replyToMessageId: submission.quote?.messageId,
          replyTo: outgoingReply,
          offlineOnly: widget.offlineMode,
        )
            .whenComplete(() {
          if (mounted) _triggerImmediateActivityPoll();
        }),
      );
      WidgetsBinding.instance.addPostFrameCallback((_) => _scrollToBottom());
      return;
    }

    if (widget.offlineMode) {
      final dmBot = (conv != null && !conv.isGroup && conv.botIds.isNotEmpty)
          ? controller.botById(conv.botIds.first)
          : null;
      final resolvedChannelTitle = (conv != null && !conv.isGroup && dmBot != null && dmBot.name.resolve(s.locale).isNotEmpty)
          ? dmBot.name.resolve(s.locale)
          : (conv?.title.resolve(s.locale) ?? _activeChannelId);
      (widget.outboxStore ?? OutboxStore.instance).enqueue(
        channelId: _activeChannelId,
        channelTitle: resolvedChannelTitle,
        text: submission.text,
        attachments: submission.attachments.map((a) => a.name).toList(),
      );
      return;
    }

    controller.sendMessage(
      _activeChannelId,
      submission.text.isEmpty ? payloadText : submission.text,
      attachments: outgoingAttachments,
      replyTo: outgoingReply,
    );
    setState(() {
      _quote = null;
      _streaming = true;
      _followStream = true;
      _showScrollToBottom = false;
      _streamingText = '';
    });
    WidgetsBinding.instance.addPostFrameCallback((_) => _scrollToBottom());

    final reply = s.tr(
      '已收到，我已结合当前上下文整理完毕：\n\n- 已核对最新报价与合规条款\n- 关键风险点已同步更新到资料库文档\n\n如需我直接推进审批或补充细节，请告诉我。',
      'Got it — I have updated the summary with the latest pricing and compliance clauses. Let me know if you want me to submit for approval.',
    );
    _simStream?.stop();
    _simStream = SimulatedStream(
      fullText: reply,
      onChunk: (chunk) {
        if (!mounted) return;
        setState(() => _streamingText = chunk);
        if (_followStream) {
          WidgetsBinding.instance.addPostFrameCallback((_) => _scrollToBottom());
        }
      },
      onDone: () {
        if (!mounted) return;
        _appendAssistant(controller, 'msg-bot', LocalizedText.same(reply));
        setState(() {
          _streaming = false;
          _streamingText = '';
        });
      },
    )..start();
  }

  void _appendAssistant(AppController controller, String idPrefix, LocalizedText text) {
    controller.applyMessages(_activeChannelId, <ChatMessage>[
      ...controller.messagesFor(_activeChannelId),
      ChatMessage(
        id: '$idPrefix-${DateTime.now().microsecondsSinceEpoch}',
        conversationId: _activeChannelId,
        role: ChatRole.assistant,
        kind: ChatBlockKind.text,
        text: text,
        data: <String, Object?>{'createdAt': DateTime.now().toUtc().toIso8601String()},
      ),
    ]);
  }

  void _stopGeneration() {
    final controller = AppScope.read(context);
    final live = LiveBackendService.maybeOf(controller);
    if (controller.isLive && live != null) {
      unawaited(live.stopGeneration(_activeChannelId).whenComplete(() {
        if (mounted) _triggerImmediateActivityPoll();
      }));
    }
    _simStream?.stop();
    if (_streaming && _streamingText.isNotEmpty) {
      _appendAssistant(controller, 'msg-bot-stopped', LocalizedText.same(_streamingText));
    }
    setState(() {
      _streaming = false;
      _streamingText = '';
      _awaitingReply = false;
      if (controller.isLive) {
        _activityRuns = const <ChannelActivityRun>[];
        _previousActiveRuns = 0;
      }
    });
  }

  Future<void> _openDocument(DocumentPreviewData document) async {
    final res = await Navigator.of(context).pushNamed(
      AppRoutes.documentViewer,
      arguments: document,
    );
    if (mounted && res is ViewerReplyRequest) {
      setState(() => _quote = QuotedReply(messageId: 'doc', author: res.title, excerpt: res.excerpt));
    }
  }

  Future<void> _openMedia(List<MediaItem> items, int index) async {
    final res = await Navigator.of(context).pushNamed(
      AppRoutes.mediaViewer,
      arguments: MediaViewerArgs(items: items, initialIndex: index, channelId: _activeChannelId),
    );
    if (mounted && res is ViewerReplyRequest) {
      setState(() => _quote = QuotedReply(messageId: 'media', author: res.title, excerpt: res.excerpt));
    }
  }

  void _openProfile(ConversationSummary? conv, BotProfile? bot) {
    if (widget.embeddedInShell && widget.onToggleInspector != null) {
      widget.onToggleInspector!();
      return;
    }
    if (conv != null && conv.isGroup) {
      Navigator.of(context).pushNamed(AppRoutes.conversationProfilePath(conv.id));
    } else if (bot != null) {
      Navigator.of(context).pushNamed(AppRoutes.botDetailsPath(bot.id));
    }
  }

  void _openRunLog({required String? botId, required String? runId}) {
    if (botId == null || botId.isEmpty) return;
    final cleanRunId = runId?.trim() ?? '';
    if (widget.embeddedInShell && widget.onOpenRunLog != null) {
      widget.onOpenRunLog!(botId, cleanRunId.isEmpty ? null : cleanRunId);
      return;
    }
    if (cleanRunId.isNotEmpty) {
      Navigator.of(context).pushNamed(AppRoutes.botRunDetailPath(botId, cleanRunId));
    } else {
      Navigator.of(context).pushNamed(AppRoutes.botDetailsPath(botId, tab: 'activity', openRunLog: true));
    }
  }

  List<ChannelActivityRun> _resolveEffectiveActivityRuns(
    AppController controller,
    ConversationSummary? conv,
    BotProfile? bot,
  ) {
    if (controller.isLive || widget.activityLoader != null) {
      return _activityRuns;
    }
    if (_streaming && bot != null) {
      final liveRun = controller.runLogsFor(bot.id).where((r) => r.isLive).firstOrNull;
      return <ChannelActivityRun>[
        ChannelActivityRun(
          runId: liveRun?.id ?? '',
          botId: bot.id,
          status: 'running',
          channelId: _activeChannelId,
          activity: _streamingText.isEmpty
              ? const ChannelActivityItem(kind: 'reasoning')
              : const ChannelActivityItem(kind: 'tool', toolName: 'SendToUser'),
        ),
      ];
    }
    if (conv != null && conv.isGroup) {
      final runs = <ChannelActivityRun>[];
      for (final bid in conv.botIds) {
        final liveRun = controller.runLogsFor(bid).where((r) => r.isLive).firstOrNull;
        final tasks = controller.tasksFor(bid);
        if (liveRun != null || tasks.isNotEmpty) {
          final queued = liveRun != null ? liveRun.status == 'queued' : tasks.first.queued;
          runs.add(ChannelActivityRun(
            runId: liveRun?.id ?? tasks.first.id,
            botId: bid,
            status: queued ? 'queued' : 'running',
            channelId: _activeChannelId,
            committed: !queued,
            activity: const ChannelActivityItem(kind: 'tool'),
          ));
        }
      }
      return runs;
    }
    if (bot != null) {
      final liveRun = controller.runLogsFor(bot.id).where((r) => r.isLive).firstOrNull;
      final tasks = controller.tasksFor(bot.id);
      if (liveRun != null || tasks.isNotEmpty) {
        final queued = liveRun != null ? liveRun.status == 'queued' : tasks.first.queued;
        return <ChannelActivityRun>[
          ChannelActivityRun(
            runId: liveRun?.id ?? tasks.first.id,
            botId: bot.id,
            status: queued ? 'queued' : 'running',
            channelId: _activeChannelId,
            activity: const ChannelActivityItem(kind: 'tool'),
          ),
        ];
      }
    }
    return const <ChannelActivityRun>[];
  }

  Future<void> _showHeaderSessionsAndTasksSheet(
    BuildContext context, {
    required BotProfile bot,
    required String? primaryDmChannelId,
    required SideChatSummary? activeSideChat,
  }) async {
    final controller = AppScope.read(context);
    final s = S.of(context);
    await showLiquidGlassSheet<void>(
      context: context,
      detents: const <double>[0.62, 0.85],
      builder: (sheetCtx) => ListenableBuilder(
        listenable: controller,
        builder: (ctx, _) {
          final theme = BotSeatTheme.of(ctx);
          final p = theme.palette;
          final sideChats = controller.sideChatsFor(bot.id);
          final tasks = filterVisibleParallelTasks(controller.parallelTasksFor(bot.id));
          return ShellSheetBody(
            title: bot.name.resolve(s.locale),
            subtitle: activeSideChat != null ? s.temporarySession : s.primaryChat,
            children: <Widget>[
              if (!controller.sideChatsUnsupported) ...<Widget>[
                Padding(
                  padding: const EdgeInsets.fromLTRB(18, 4, 14, 6),
                  child: Row(
                    children: <Widget>[
                      Text(s.temporarySessions, style: theme.typography.sectionHeader),
                      const Spacer(),
                      InlineCapsuleButton(
                        key: const ValueKey<String>('header-sheet-new-side-chat'),
                        label: '+ ${s.newTemporarySession}',
                        onPressed: () {
                          Navigator.of(sheetCtx).pop();
                          unawaited(_createAndOpenSideChat(bot));
                        },
                      ),
                    ],
                  ),
                ),
                GroupedSection(
                  children: <Widget>[
                    GroupedRow(
                      key: const ValueKey<String>('header-sheet-primary-dm'),
                      icon: activeSideChat == null ? BotSeatIcons.check : BotSeatIcons.house,
                      title: s.primaryChat,
                      value: activeSideChat == null ? s.tr('当前', 'Active') : null,
                      onTap: () {
                        Navigator.of(sheetCtx).pop();
                        if (primaryDmChannelId != null) {
                          unawaited(_switchToSession(
                            bot: bot,
                            targetChannelId: primaryDmChannelId,
                            isSideChat: false,
                          ));
                        }
                      },
                    ),
                    for (final sc in sideChats)
                      GroupedRow(
                        key: ValueKey<String>('header-sheet-side-chat-${sc.channelId}'),
                        icon: activeSideChat?.channelId == sc.channelId ? BotSeatIcons.check : BotSeatIcons.message,
                        title: sc.name.isEmpty ? s.temporarySession : sc.name,
                        subtitle: !sc.isOpen
                            ? s.sessionClosedBadge
                            : (sc.lastMessagePreview?.isNotEmpty == true ? sc.lastMessagePreview : null),
                        value: sc.unreadCount > 0 ? s.unreadMessagesCount(sc.unreadCount) : null,
                        onTap: () {
                          Navigator.of(sheetCtx).pop();
                          unawaited(_switchToSession(
                            bot: bot,
                            targetChannelId: sc.channelId,
                            isSideChat: true,
                            reopenIfClosed: true,
                          ));
                        },
                      ),
                  ],
                ),
              ],
              if (!controller.tasksUnsupported) ...<Widget>[
                Padding(
                  padding: const EdgeInsets.fromLTRB(18, 12, 14, 6),
                  child: Row(
                    children: <Widget>[
                      Text(s.parallelTasks, style: theme.typography.sectionHeader),
                      const Spacer(),
                      InlineCapsuleButton(
                        key: const ValueKey<String>('header-sheet-new-task'),
                        label: '+ ${s.newParallelTask}',
                        onPressed: () {
                          Navigator.of(sheetCtx).pop();
                          unawaited(showCreateParallelTaskSheet(
                            context,
                            botId: bot.id,
                            originChannelId: _activeChannelId,
                          ));
                        },
                      ),
                    ],
                  ),
                ),
                if (tasks.isEmpty)
                  Padding(
                    padding: const EdgeInsets.symmetric(horizontal: 18, vertical: 8),
                    child: Text(
                      s.tr('当前没有并行任务', 'No parallel tasks right now'),
                      style: theme.typography.caption.copyWith(color: p.muted),
                    ),
                  )
                else
                  GroupedSection(
                    children: <Widget>[
                      for (final task in tasks)
                        GroupedRow(
                          key: ValueKey<String>('header-sheet-task-${task.id}'),
                          icon: task.isCompleted ? BotSeatIcons.checkCircle : BotSeatIcons.bolt,
                          title: task.title.isEmpty ? s.parallelTasks : task.title,
                          value: s.taskStatusLabel(task.status),
                          onTap: () {
                            Navigator.of(sheetCtx).pop();
                            unawaited(_openTaskSheet(bot, task, primaryDmChannelId));
                          },
                        ),
                    ],
                  ),
              ],
            ],
          );
        },
      ),
    );
  }

  Future<void> _openTaskSheet(
    BotProfile bot,
    BotTaskSummary task,
    String? primaryDmChannelId,
  ) {
    return showParallelTaskBottomSheet(
      context,
      botId: bot.id,
      task: task,
      draftStore: _drafts,
      onOpenOriginChannel: (originChannelId) {
        final controller = AppScope.read(context);
        final isSide = controller.sideChatByChannelId(originChannelId) != null;
        if (isSide) {
          unawaited(_switchToSession(
            bot: bot,
            targetChannelId: originChannelId,
            isSideChat: true,
            reopenIfClosed: true,
          ));
        } else if (primaryDmChannelId != null) {
          unawaited(_switchToSession(
            bot: bot,
            targetChannelId: primaryDmChannelId,
            isSideChat: false,
          ));
        }
      },
    );
  }

  Widget _buildActivityCountChip(
    BuildContext context, {
    required int count,
    Color? dotColor,
    bool accentText = false,
  }) {
    final theme = BotSeatTheme.of(context);
    final p = theme.palette;
    return Container(
      constraints: const BoxConstraints(minWidth: 16),
      height: 18,
      padding: const EdgeInsets.symmetric(horizontal: 4),
      decoration: BoxDecoration(
        color: p.text.withValues(alpha: p.isDark ? 0.12 : 0.07),
        borderRadius: BorderRadius.circular(999),
      ),
      child: Row(
        mainAxisSize: MainAxisSize.min,
        mainAxisAlignment: MainAxisAlignment.center,
        children: <Widget>[
          if (dotColor != null) ...<Widget>[
            Container(
              width: 5.5,
              height: 5.5,
              decoration: BoxDecoration(
                color: dotColor,
                shape: BoxShape.circle,
              ),
            ),
            const SizedBox(width: 3),
          ],
          Text(
            '$count',
            style: theme.typography.caption.copyWith(
              fontSize: 11,
              height: 1.0,
              fontWeight: uiWeight(FontWeight.w600),
              color: accentText ? p.link : p.text2,
              fontFeatures: const <FontFeature>[FontFeature.tabularFigures()],
            ),
          ),
        ],
      ),
    );
  }

  /// Right-aligned compact liquid-glass activity capsule mounted above the
  /// composer's right edge. Visible ONLY when at least one parallel task or
  /// temporary session exists. On mobile, text labels are omitted so only the
  /// logo icon, status indicator, and count are displayed.
  Widget _buildActivityCapsule(
    BuildContext context, {
    required List<BotTaskSummary> visibleTasks,
    required List<SideChatSummary> visibleSideChats,
    required SideChatSummary? activeSideChat,
    required bool currentChannelRunning,
  }) {
    final s = S.of(context);
    final theme = BotSeatTheme.of(context);
    final p = theme.palette;
    final showTasksSegment = visibleTasks.isNotEmpty;
    final showSideChatsSegment = visibleSideChats.isNotEmpty;

    final activeTasks = visibleTasks.where((t) => t.isActive).toList(growable: false);
    final finishedTasks = visibleTasks.where((t) => !t.isActive).toList(growable: false);
    final waitingApprovalCount = activeTasks.where((t) => t.isWaitingApproval).length;
    final hasUnreadCompletedTasks = finishedTasks.any((t) => t.hasUnreadResult);
    final hasRunningTasks = activeTasks.isNotEmpty;
    final taskDisplayCount = hasRunningTasks ? activeTasks.length : visibleTasks.length;

    final Color? taskDotColor = waitingApprovalCount > 0
        ? p.warn
        : hasRunningTasks
            ? p.okBright
            : hasUnreadCompletedTasks
                ? p.link
                : null;

    final hasRunningSideChats = visibleSideChats.any(
      (sc) => sc.activeTaskCount > 0 || (currentChannelRunning && sc.channelId == _activeChannelId),
    );
    final sideChatUnreadTotal = visibleSideChats.fold<int>(0, (sum, sc) => sum + sc.unreadCount);
    final isPrimarySelected = activeSideChat == null;

    final Color? sideChatDotColor = hasRunningSideChats
        ? p.okBright
        : sideChatUnreadTotal > 0
            ? p.notification
            : !isPrimarySelected
                ? p.link
                : null;

    return Semantics(
      button: true,
      toggled: _activityPopoverExpanded,
      label: s.composerActivityToggle,
      child: GestureDetector(
        key: const ValueKey<String>('composer-activity-pill'),
        behavior: HitTestBehavior.opaque,
        onTap: _toggleActivityPopover,
        child: LiquidGlassSurface(
          tier: GlassTier.floating,
          height: 34,
          borderRadius: BorderRadius.circular(999),
          debugLabel: 'composer-activity-pill',
          padding: const EdgeInsets.fromLTRB(8, 0, 6, 0),
          child: Row(
            mainAxisSize: MainAxisSize.min,
            crossAxisAlignment: CrossAxisAlignment.center,
            children: <Widget>[
              if (showTasksSegment)
                Row(
                  key: const ValueKey<String>('composer-activity-task-count'),
                  mainAxisSize: MainAxisSize.min,
                  children: <Widget>[
                    Icon(
                      BotSeatIcons.layers,
                      size: 14,
                      color: waitingApprovalCount > 0
                          ? p.warn
                          : (_activityPopoverExpanded ? p.text : p.text2),
                    ),
                    const SizedBox(width: 3),
                    _buildActivityCountChip(
                      context,
                      count: taskDisplayCount,
                      dotColor: taskDotColor,
                      accentText: !hasRunningTasks && hasUnreadCompletedTasks,
                    ),
                  ],
                ),
              if (showTasksSegment && showSideChatsSegment)
                Container(
                  width: 1,
                  height: 12,
                  margin: const EdgeInsets.symmetric(horizontal: 6),
                  color: p.hairline,
                ),
              if (showSideChatsSegment)
                Row(
                  key: const ValueKey<String>('composer-activity-side-chat-count'),
                  mainAxisSize: MainAxisSize.min,
                  children: <Widget>[
                    Icon(
                      BotSeatIcons.message,
                      size: 14,
                      color: _activityPopoverExpanded ? p.text : p.text2,
                    ),
                    const SizedBox(width: 3),
                    _buildActivityCountChip(
                      context,
                      count: visibleSideChats.length,
                      dotColor: sideChatDotColor,
                      accentText: !hasRunningSideChats && (!isPrimarySelected || sideChatUnreadTotal > 0),
                    ),
                  ],
                ),
              const SizedBox(width: 4),
              Icon(
                _activityPopoverExpanded ? BotSeatIcons.chevronDown : BotSeatIcons.chevronUp,
                size: 13,
                color: _activityPopoverExpanded ? p.text2 : p.muted,
              ),
            ],
          ),
        ),
      ),
    );
  }

  Widget _buildActivityTaskRow(
    BuildContext context, {
    required BotProfile bot,
    required BotTaskSummary task,
    required String? primaryDmChannelId,
  }) {
    final s = S.of(context);
    final theme = BotSeatTheme.of(context);
    final p = theme.palette;
    final waiting = task.isWaitingApproval;
    final running = task.isActive && !waiting;
    final IconData iconData = waiting
        ? BotSeatIcons.warning
        : task.isCompleted
            ? BotSeatIcons.checkCircle
            : (task.isFailed || task.isCancelled)
                ? BotSeatIcons.xCircle
                : BotSeatIcons.layers;
    final Color iconColor = waiting
        ? p.warn
        : task.isCompleted
            ? p.ok
            : task.isFailed
                ? p.danger
                : p.text2;
    final statusText = task.isCompleted && task.hasUnreadResult
        ? s.viewResult
        : s.taskStatusLabel(task.status);
    final canDelete = !task.isActive;

    return Row(
      key: ValueKey<String>('composer-task-row-${task.id}'),
      children: <Widget>[
        Expanded(
          child: GestureDetector(
            key: ValueKey<String>('composer-task-chip-${task.id}'),
            behavior: HitTestBehavior.opaque,
            onTap: () {
              _collapseActivityPopover();
              unawaited(_openTaskSheet(bot, task, primaryDmChannelId));
            },
            child: Padding(
              padding: const EdgeInsets.symmetric(horizontal: 10, vertical: 8),
              child: Row(
                children: <Widget>[
                  Icon(iconData, size: 15, color: iconColor),
                  const SizedBox(width: 8),
                  Expanded(
                    child: Text(
                      task.title.isEmpty ? s.parallelTasks : task.title,
                      maxLines: 1,
                      overflow: TextOverflow.ellipsis,
                      style: theme.typography.body.copyWith(
                        fontSize: 13,
                        color: p.text,
                      ),
                    ),
                  ),
                  const SizedBox(width: 8),
                  if (running || task.hasUnreadResult) ...<Widget>[
                    Container(
                      width: 6,
                      height: 6,
                      decoration: BoxDecoration(
                        color: running ? p.okBright : p.link,
                        shape: BoxShape.circle,
                      ),
                    ),
                    const SizedBox(width: 5),
                  ],
                  Text(
                    statusText,
                    style: theme.typography.caption.copyWith(
                      fontSize: 11.5,
                      color: task.hasUnreadResult ? p.link : p.muted,
                      fontWeight: task.hasUnreadResult ? uiWeight(FontWeight.w600) : FontWeight.w400,
                    ),
                  ),
                ],
              ),
            ),
          ),
        ),
        if (canDelete)
          Semantics(
            button: true,
            label: s.deleteTask,
            child: GestureDetector(
              key: ValueKey<String>('composer-task-delete-${task.id}'),
              behavior: HitTestBehavior.opaque,
              onTap: () => unawaited(_deleteParallelTask(bot, task.id)),
              child: SizedBox(
                width: 28,
                height: 30,
                child: Center(
                  child: Icon(BotSeatIcons.trash, size: 13, color: p.muted),
                ),
              ),
            ),
          ),
      ],
    );
  }

  Widget _buildActivityPopover(
    BuildContext context, {
    required BotProfile bot,
    required List<BotTaskSummary> visibleTasks,
    required List<SideChatSummary> visibleSideChats,
    required SideChatSummary? activeSideChat,
    required String? primaryDmChannelId,
    required bool currentChannelRunning,
  }) {
    final s = S.of(context);
    final theme = BotSeatTheme.of(context);
    final p = theme.palette;
    final media = MediaQuery.of(context);
    final bottomObstruction = math.max(media.viewInsets.bottom, media.padding.bottom);
    final availableHeight = media.size.height - media.padding.top - bottomObstruction - 210;
    final maxPopupHeight = availableHeight.clamp(100.0, 320.0);
    final popupWidth = math.min(312.0, media.size.width - 28.0);

    final showTasksSegment = visibleTasks.isNotEmpty;
    final showSideChatsSegment = visibleSideChats.isNotEmpty;
    final activeTasks = visibleTasks.where((t) => t.isActive).toList(growable: false);
    final finishedTasks = visibleTasks.where((t) => !t.isActive).toList(growable: false);
    final unreadCompletedTasks = finishedTasks.where((t) => t.hasUnreadResult).toList(growable: false);
    final primaryTasks = activeTasks.isNotEmpty
        ? <BotTaskSummary>[...activeTasks, ...unreadCompletedTasks]
        : visibleTasks;
    final pastTasks = activeTasks.isNotEmpty
        ? finishedTasks.where((t) => !t.hasUnreadResult).toList(growable: false)
        : const <BotTaskSummary>[];
    final taskDisplayCount = activeTasks.isNotEmpty ? activeTasks.length : visibleTasks.length;

    return Container(
      key: const ValueKey<String>('composer-activity-popover'),
      width: popupWidth,
      decoration: BoxDecoration(
        color: p.card,
        borderRadius: BorderRadius.circular(18),
        border: Border.all(color: p.hairline, width: 0.75),
        boxShadow: <BoxShadow>[
          BoxShadow(
            color: p.isDark ? const Color(0x52000000) : const Color(0x18000000),
            blurRadius: 20,
            offset: const Offset(0, -4),
          ),
        ],
      ),
      child: ConstrainedBox(
        constraints: BoxConstraints(maxHeight: maxPopupHeight),
        child: SingleChildScrollView(
          key: const ValueKey<String>('composer-activity-scroll'),
          padding: const EdgeInsets.symmetric(vertical: 8, horizontal: 6),
          child: Column(
            mainAxisSize: MainAxisSize.min,
            crossAxisAlignment: CrossAxisAlignment.stretch,
            children: <Widget>[
              if (_sessionError != null)
                Padding(
                  padding: const EdgeInsets.fromLTRB(10, 2, 10, 6),
                  child: Text(
                    _sessionError!,
                    style: theme.typography.caption.copyWith(color: p.danger),
                  ),
                ),
              if (showTasksSegment)
                Column(
                  key: const ValueKey<String>('composer-activity-tasks-section'),
                  mainAxisSize: MainAxisSize.min,
                  crossAxisAlignment: CrossAxisAlignment.stretch,
                  children: <Widget>[
                    Padding(
                      padding: const EdgeInsets.fromLTRB(10, 2, 6, 4),
                      child: Row(
                        children: <Widget>[
                          Text(
                            s.parallelTasks,
                            style: theme.typography.caption.copyWith(
                              fontSize: 11.5,
                              fontWeight: uiWeight(FontWeight.w600),
                              color: p.muted,
                            ),
                          ),
                          const Spacer(),
                          _buildActivityCountChip(context, count: taskDisplayCount),
                          if (finishedTasks.isNotEmpty) ...<Widget>[
                            const SizedBox(width: 4),
                            Semantics(
                              button: true,
                              label: s.clearFinishedTasks,
                              child: GestureDetector(
                                key: const ValueKey<String>('composer-tasks-clear-btn'),
                                behavior: HitTestBehavior.opaque,
                                onTap: () => unawaited(_clearFinishedParallelTasks(bot)),
                                child: SizedBox(
                                  width: 24,
                                  height: 24,
                                  child: Center(
                                    child: Icon(BotSeatIcons.close, size: 13, color: p.muted),
                                  ),
                                ),
                              ),
                            ),
                          ],
                        ],
                      ),
                    ),
                    for (final task in primaryTasks)
                      _buildActivityTaskRow(
                        context,
                        bot: bot,
                        task: task,
                        primaryDmChannelId: primaryDmChannelId,
                      ),
                    if (pastTasks.isNotEmpty) ...<Widget>[
                      GestureDetector(
                        key: const ValueKey<String>('composer-activity-history-toggle'),
                        behavior: HitTestBehavior.opaque,
                        onTap: () => setState(() => _taskHistoryExpanded = !_taskHistoryExpanded),
                        child: Padding(
                          padding: const EdgeInsets.symmetric(horizontal: 10, vertical: 6),
                          child: Row(
                            children: <Widget>[
                              Icon(
                                _taskHistoryExpanded ? BotSeatIcons.chevronDown : BotSeatIcons.chevronRight,
                                size: 13,
                                color: p.muted,
                              ),
                              const SizedBox(width: 4),
                              Text(
                                s.taskHistoryToggle(pastTasks.length),
                                style: theme.typography.caption.copyWith(color: p.muted),
                              ),
                            ],
                          ),
                        ),
                      ),
                      if (_taskHistoryExpanded)
                        for (final task in pastTasks)
                          _buildActivityTaskRow(
                            context,
                            bot: bot,
                            task: task,
                            primaryDmChannelId: primaryDmChannelId,
                          ),
                    ],
                  ],
                ),
              if (showTasksSegment && showSideChatsSegment)
                Padding(
                  padding: const EdgeInsets.symmetric(horizontal: 10, vertical: 6),
                  child: SizedBox(height: 0.5, child: ColoredBox(color: p.separator)),
                ),
              if (showSideChatsSegment)
                Column(
                  key: const ValueKey<String>('composer-activity-side-chats-section'),
                  mainAxisSize: MainAxisSize.min,
                  crossAxisAlignment: CrossAxisAlignment.stretch,
                  children: <Widget>[
                    Padding(
                      padding: const EdgeInsets.fromLTRB(10, 2, 10, 4),
                      child: Row(
                        children: <Widget>[
                          Text(
                            s.temporarySessions,
                            style: theme.typography.caption.copyWith(
                              fontSize: 11.5,
                              fontWeight: uiWeight(FontWeight.w600),
                              color: p.muted,
                            ),
                          ),
                          const Spacer(),
                          _buildActivityCountChip(context, count: visibleSideChats.length),
                        ],
                      ),
                    ),
                    // Primary DM option
                    GestureDetector(
                      key: const ValueKey<String>('composer-side-chat-option-primary'),
                      behavior: HitTestBehavior.opaque,
                      onTap: () {
                        if (primaryDmChannelId != null) {
                          unawaited(_switchToSession(
                            bot: bot,
                            targetChannelId: primaryDmChannelId,
                            isSideChat: false,
                          ));
                        } else {
                          _collapseActivityPopover();
                        }
                      },
                      child: Container(
                        decoration: BoxDecoration(
                          color: activeSideChat == null ? p.surface.withValues(alpha: 0.72) : null,
                          borderRadius: BorderRadius.circular(10),
                        ),
                        padding: const EdgeInsets.symmetric(horizontal: 10, vertical: 8),
                        child: Row(
                          children: <Widget>[
                            SizedBox(
                              width: 18,
                              child: activeSideChat == null
                                  ? Icon(BotSeatIcons.check, size: 14, color: p.link)
                                  : const SizedBox.shrink(),
                            ),
                            const SizedBox(width: 6),
                            Expanded(
                              child: Text(
                                s.primaryChat,
                                maxLines: 1,
                                overflow: TextOverflow.ellipsis,
                                style: theme.typography.body.copyWith(
                                  fontSize: 13,
                                  fontWeight: activeSideChat == null ? uiWeight(FontWeight.w600) : FontWeight.w400,
                                ),
                              ),
                            ),
                          ],
                        ),
                      ),
                    ),
                    for (final sc in visibleSideChats) ...<Widget>[
                      const SizedBox(height: 2),
                      Row(
                        key: ValueKey<String>('composer-side-chat-row-${sc.channelId}'),
                        children: <Widget>[
                          Expanded(
                            child: GestureDetector(
                              key: ValueKey<String>('composer-side-chat-option-${sc.channelId}'),
                              behavior: HitTestBehavior.opaque,
                              onTap: () => unawaited(_switchToSession(
                                bot: bot,
                                targetChannelId: sc.channelId,
                                isSideChat: true,
                                reopenIfClosed: true,
                              )),
                              child: Container(
                                decoration: BoxDecoration(
                                  color: activeSideChat?.channelId == sc.channelId
                                      ? p.surface.withValues(alpha: 0.72)
                                      : null,
                                  borderRadius: BorderRadius.circular(10),
                                ),
                                padding: const EdgeInsets.symmetric(horizontal: 10, vertical: 8),
                                child: Row(
                                  children: <Widget>[
                                    SizedBox(
                                      width: 18,
                                      child: activeSideChat?.channelId == sc.channelId
                                          ? Icon(BotSeatIcons.check, size: 14, color: p.link)
                                          : const SizedBox.shrink(),
                                    ),
                                    const SizedBox(width: 6),
                                    Expanded(
                                      child: Column(
                                        crossAxisAlignment: CrossAxisAlignment.start,
                                        mainAxisSize: MainAxisSize.min,
                                        children: <Widget>[
                                          Text(
                                            sc.name.isEmpty ? s.temporarySession : sc.name,
                                            maxLines: 1,
                                            overflow: TextOverflow.ellipsis,
                                            style: theme.typography.body.copyWith(
                                              fontSize: 13,
                                              fontWeight: activeSideChat?.channelId == sc.channelId
                                                  ? uiWeight(FontWeight.w600)
                                                  : FontWeight.w400,
                                              color: sc.isOpen ? p.text : p.muted,
                                            ),
                                          ),
                                          if (!sc.isOpen)
                                            Text(
                                              s.sessionClosedBadge,
                                              style: theme.typography.caption.copyWith(fontSize: 10.5, color: p.muted),
                                            ),
                                        ],
                                      ),
                                    ),
                                    if (sc.activeTaskCount > 0 ||
                                        (currentChannelRunning && sc.channelId == _activeChannelId)) ...<Widget>[
                                      const SizedBox(width: 6),
                                      Container(
                                        width: 6.5,
                                        height: 6.5,
                                        decoration: BoxDecoration(color: p.okBright, shape: BoxShape.circle),
                                      ),
                                    ],
                                    if (sc.unreadCount > 0) ...<Widget>[
                                      const SizedBox(width: 6),
                                      Container(
                                        padding: const EdgeInsets.symmetric(horizontal: 5.5, vertical: 1),
                                        decoration: BoxDecoration(
                                          color: p.notification,
                                          borderRadius: BorderRadius.circular(999),
                                        ),
                                        child: Text(
                                          sc.unreadCount > 99 ? '99+' : '${sc.unreadCount}',
                                          style: theme.typography.badge.copyWith(fontSize: 10, fontWeight: FontWeight.w700),
                                        ),
                                      ),
                                    ],
                                  ],
                                ),
                              ),
                            ),
                          ),
                          GestureDetector(
                            key: ValueKey<String>('composer-side-chat-menu-${sc.channelId}'),
                            behavior: HitTestBehavior.opaque,
                            onTap: () {
                              _collapseActivityPopover();
                              unawaited(showSideChatActionsSheet(
                                context,
                                botId: bot.id,
                                sideChat: sc,
                                onDeleted: () {
                                  if (mounted &&
                                      _activeChannelId == sc.channelId &&
                                      primaryDmChannelId != null) {
                                    unawaited(_switchToSession(
                                      bot: bot,
                                      targetChannelId: primaryDmChannelId,
                                      isSideChat: false,
                                    ));
                                  }
                                },
                              ));
                            },
                            child: SizedBox(
                              width: 28,
                              height: 30,
                              child: Center(
                                child: Icon(BotSeatIcons.dots, size: 14, color: p.muted),
                              ),
                            ),
                          ),
                        ],
                      ),
                    ],
                  ],
                ),
            ],
          ),
        ),
      ),
    );
  }

  @override
  Widget build(BuildContext context) {
    final controller = AppScope.of(context);
    final s = S.of(context);
    final theme = BotSeatTheme.of(context);
    final p = theme.palette;
    // Only the keyboard-independent top inset is read here: keyboard-driven insets are consumed by
    // [_ChatThreadList] / [_KeyboardBottomVeil] so a keyboard animation frame does not rebuild the
    // whole screen (and every message widget) on each frame.
    final safeTop = MediaQuery.viewPaddingOf(context).top;
    final live = LiveBackendService.maybeOf(controller);
    final sessionCtx = _resolveSessionContext(controller);
    _activeDraftKey = sessionCtx.draftKey;
    _activeLegacyDraftKey = sessionCtx.legacyDraftKey;
    final conv = sessionCtx.conv;
    final activeSideChat = sessionCtx.sideChat;
    final bot = sessionCtx.bot;
    final isGroupChat = sessionCtx.isGroupChat;
    final primaryDmChannelId = sessionCtx.primaryDmChannelId;
    if (bot != null) _originBotId = bot.id;

    // If the currently viewed temporary session was deleted remotely, fall back cleanly to Primary DM.
    if (!isGroupChat &&
        activeSideChat == null &&
        conv == null &&
        primaryDmChannelId != null &&
        primaryDmChannelId != _activeChannelId) {
      WidgetsBinding.instance.addPostFrameCallback((_) {
        if (mounted && bot != null) {
          unawaited(_switchToSession(bot: bot, targetChannelId: primaryDmChannelId, isSideChat: false));
        }
      });
    }

    final isRobotDmOrSideChat = !isGroupChat && bot != null;
    final showSpec023Ui = isRobotDmOrSideChat && (!controller.sideChatsUnsupported || !controller.tasksUnsupported);
    final visibleSideChats = (isRobotDmOrSideChat && !controller.sideChatsUnsupported)
        ? controller.sideChatsFor(bot.id)
        : const <SideChatSummary>[];
    final taskNow = (debugParallelTaskNowOverride?.call() ?? DateTime.now()).toUtc();
    final visibleBotTasks = (isRobotDmOrSideChat && !controller.tasksUnsupported)
        ? filterVisibleParallelTasks(controller.parallelTasksFor(bot.id), now: taskNow)
        : const <BotTaskSummary>[];
    _syncTaskExpiryTimer(visibleBotTasks, taskNow);
    final showActivityCapsule = isRobotDmOrSideChat && (visibleBotTasks.isNotEmpty || visibleSideChats.isNotEmpty);
    final activityExpanded = showActivityCapsule && _activityPopoverExpanded;
    final showHeaderSessionBar = showSpec023Ui && activeSideChat != null;

    final effectiveMediaHooks = _resolveMediaHooks(controller, live, bot?.id);
    final botsById = <String, BotProfile>{for (final b in controller.bots) b.id: b};
    final effectiveRuns = _resolveEffectiveActivityRuns(controller, conv, bot);
    final primaryRun = effectiveRuns.where((r) => r.status == 'running').firstOrNull ?? effectiveRuns.firstOrNull;
    final groupActivity = isGroupChat ? computeGroupChatActivity(effectiveRuns, botsById, s.locale) : null;
    final wantsThinking = groupActivity != null ? groupActivity.isActive : primaryRun != null;
    final previews = <String, String>{
      if (controller.settings.streamReplies)
        if (controller.isLive && controller.activeSpace?.id == _previewScope)
          ..._livePreviews
        else if (!controller.isLive && _streaming && _streamingText.isNotEmpty)
          bot?.id ?? '': _streamingText,
    };
    final showThinkingSlot = wantsThinking && (previews.isEmpty || isGroupChat);
    final thinkingBotId = primaryRun?.botId.isNotEmpty == true ? primaryRun!.botId : bot?.id;
    final thinkingBot = thinkingBotId == null ? bot : (botsById[thinkingBotId] ?? bot);
    final thinkingText =
        groupActivity != null ? groupActivity.text : channelActivityLabel(thinkingActivityKey(primaryRun), s.locale);

    final messages = <ChatMessage>[
      if (!controller.isLive && activeSideChat == null) ...ChatShowcase.extraFor(_activeChannelId),
      ...controller.messagesFor(_activeChannelId),
    ];
    final threadItems = <Widget>[
      ..._buildThread(context, messages, s, conv, controller),
      for (final preview in previews.entries) ...<Widget>[
        if (isGroupChat && botsById.containsKey(preview.key))
          Text(botsById[preview.key]!.name.resolve(s.locale), style: TextStyle(color: p.link)),
        _BotBubble(
          key: ValueKey<String>(isGroupChat ? 'chat-streaming-bubble-${preview.key}' : 'chat-streaming-bubble'),
          child: MarkdownView(data: preview.value, streaming: true, enableRichBlocks: true),
        ),
        const SizedBox(height: 10),
      ],
      if (showThinkingSlot)
        BotThinkingSlot(
          text: thinkingText,
          bot: thinkingBot,
          avatarBytesResolver: controller.avatarBytesFor,
          groupActivity: groupActivity,
          openLabel: s.tr('查看运行日志', 'View run log'),
          onOpen: thinkingBotId == null
              ? null
              : () => _openRunLog(
                    botId: thinkingBotId,
                    runId: primaryRun?.runId,
                  ),
        ),
    ];
    final reversedItems = threadItems.reversed.toList(growable: false);
    final botDisplayName = bot?.name.resolve(s.locale).trim();
    final title = activeSideChat != null
        ? (activeSideChat.name.isEmpty ? s.temporarySession : activeSideChat.name)
        : (!isGroupChat && botDisplayName != null && botDisplayName.isNotEmpty
            ? botDisplayName
            : (conv?.title.resolve(s.locale) ?? botDisplayName ?? s.tr('对话', 'Chat')));
    final placeholderTarget = activeSideChat != null
        ? ((botDisplayName != null && botDisplayName.isNotEmpty) ? botDisplayName : title)
        : title;

    final currentChannelRunning = _streaming || effectiveRuns.isNotEmpty;
    if (widget.embeddedInShell) {
      _shellRef = TabletShellScope.maybeOf(context);
      _shellRef?.setStopGenerationHandler(currentChannelRunning ? _stopGeneration : null);
    }
    final Widget? aboveComposerTrailing = showActivityCapsule
        ? _buildActivityCapsule(
            context,
            visibleTasks: visibleBotTasks,
            visibleSideChats: visibleSideChats,
            activeSideChat: activeSideChat,
            currentChannelRunning: currentChannelRunning,
          )
        : null;
    final Widget? aboveComposerPopup = activityExpanded
        ? _buildActivityPopover(
            context,
            bot: bot,
            visibleTasks: visibleBotTasks,
            visibleSideChats: visibleSideChats,
            activeSideChat: activeSideChat,
            primaryDmChannelId: primaryDmChannelId,
            currentChannelRunning: currentChannelRunning,
          )
        : null;

    final exchange = _activeA2aExchange;
    final exchangeMessages = exchange == null
        ? const <ChatMessage>[]
        : selectA2AExchangeMessages(
            messages,
            peerId: exchange.peerId,
            peerName: exchange.peerName,
          );
    final exchangePeerBot = exchange?.peerId != null ? controller.botById(exchange!.peerId!) : null;
    final exchangePeerName = exchangePeerBot?.name.resolve(s.locale) ??
        exchange?.peerName ??
        s.tr('智能体', 'Agent');
    final exchangeSelfName = botDisplayName ?? title;
    final exchangeOpen = exchange != null && exchangeMessages.isNotEmpty;

    final layout = ResponsiveScope.of(context);
    final chatBody = ColoredBox(
      color: p.background,
      child: Stack(
        children: <Widget>[
          Positioned.fill(
            child: _ChatThreadList(
              controller: _scrollController,
              items: reversedItems,
              maxContentWidth: layout.chatMaxWidth,
              extraTop: showHeaderSessionBar ? 34 : 0,
              extraBottom: (_quote != null ? 44 : 0) + (showActivityCapsule ? 36 : 0),
            ),
          ),
          // Thin status-bar / home-indicator veils only (zero live-blur budget cost): content must
          // stay visibly alive behind the floating glass bars so the shader has something to refract.
          Positioned(
            top: 0,
            left: 0,
            right: 0,
            height: safeTop + 10,
            child: IgnorePointer(
              child: DecoratedBox(
                decoration: BoxDecoration(
                  gradient: LinearGradient(
                    begin: Alignment.topCenter,
                    end: Alignment.bottomCenter,
                    colors: <Color>[
                      p.background.withValues(alpha: 0.86),
                      p.background.withValues(alpha: 0),
                    ],
                  ),
                ),
              ),
            ),
          ),
          _KeyboardBottomVeil(color: p.background),
          Positioned(
            top: 0,
            left: 0,
            right: 0,
            child: FloatingTopCapsuleBar(
              scrollController: _scrollController,
              centerTitle: true,
              leading: widget.embeddedInShell
                  ? widget.leadingAccessory
                  : GlassIconCapsuleButton(
                      key: const ValueKey<String>('chat-back'),
                      icon: BotSeatIcons.chevronLeft,
                      semanticLabel: s.back,
                      onPressed: () {
                        if (activityExpanded) {
                          _collapseActivityPopover();
                        } else {
                          Navigator.of(context).maybePop();
                        }
                      },
                    ),
              title: GestureDetector(
                onLongPress: () => showActivityPanelSheet(context, botId: bot?.id, outbox: widget.outboxStore),
                child: GlassTitlePill(
                  key: const ValueKey<String>('chat-title-pill'),
                  title: title,
                  subtitle: activeSideChat != null
                      ? Text('${s.temporarySession}${botDisplayName != null ? ' · $botDisplayName' : ''}')
                      : null,
                  leading: bot == null
                      ? null
                      : BotAvatar(
                          spec: bot.avatar,
                          size: 28,
                          imageBytes: controller.avatarBytesFor(bot.avatarUrl),
                        ),
                  onPressed: () => _openProfile(conv, bot),
                ),
              ),
              trailing: <Widget>[
                if (widget.embeddedInShell && widget.onToggleInspector != null)
                  GlassCapsuleGroup(
                    debugLabel: 'chat-top-trailing',
                    children: <Widget>[
                      GlassIconCapsuleButton(
                        key: const ValueKey<String>('chat-call-btn'),
                        icon: BotSeatIcons.phone,
                        embedded: true,
                        semanticLabel: s.tr('实时语音', 'Voice call'),
                        onPressed: () => showActivityPanelSheet(context, botId: bot?.id, outbox: widget.outboxStore),
                      ),
                      GlassIconCapsuleButton(
                        key: const ValueKey<String>('chat-inspector-toggle'),
                        icon: BotSeatIcons.sidebar,
                        color: widget.inspectorOpen ? theme.accent.color : null,
                        embedded: true,
                        semanticLabel: widget.inspectorOpen
                            ? s.tr('收起详情栏', 'Hide details')
                            : s.tr('展开详情栏', 'Show details'),
                        onPressed: widget.onToggleInspector,
                      ),
                    ],
                  )
                else
                  GlassIconCapsuleButton(
                    key: const ValueKey<String>('chat-call-btn'),
                    icon: BotSeatIcons.phone,
                    semanticLabel: s.tr('实时语音', 'Voice call'),
                    onPressed: () => showActivityPanelSheet(context, botId: bot?.id, outbox: widget.outboxStore),
                  ),
              ],
            ),
          ),
              // Compact temporary-session header bar (shown only while inside a temporary session).
              if (showHeaderSessionBar)
                Positioned(
                  top: safeTop + BotSeatMetrics.topBarSafeGap + BotSeatMetrics.topBarHeight + 6,
                  left: BotSeatMetrics.barSideInset,
                  right: BotSeatMetrics.barSideInset,
                  child: Row(
                    key: const ValueKey<String>('chat-header-session-bar'),
                    children: <Widget>[
                      Flexible(
                        child: GestureDetector(
                          key: const ValueKey<String>('chat-header-session-pill'),
                          behavior: HitTestBehavior.opaque,
                          onTap: () => unawaited(_showHeaderSessionsAndTasksSheet(
                            context,
                            bot: bot,
                            primaryDmChannelId: primaryDmChannelId,
                            activeSideChat: activeSideChat,
                          )),
                          child: Container(
                            height: 28,
                            padding: const EdgeInsets.symmetric(horizontal: 10),
                            decoration: BoxDecoration(
                              color: p.card.withValues(alpha: 0.94),
                              borderRadius: BorderRadius.circular(999),
                              border: Border.all(color: p.hairline, width: 0.75),
                            ),
                            child: Row(
                              mainAxisSize: MainAxisSize.min,
                              children: <Widget>[
                                Icon(
                                  BotSeatIcons.message,
                                  size: 13,
                                  color: p.text2,
                                ),
                                const SizedBox(width: 5),
                                Flexible(
                                  child: Text(
                                    activeSideChat.name.isEmpty ? s.temporarySession : activeSideChat.name,
                                    maxLines: 1,
                                    overflow: TextOverflow.ellipsis,
                                    style: theme.typography.caption.copyWith(
                                      fontSize: 11.5,
                                      fontWeight: uiWeight(FontWeight.w600),
                                      color: p.text,
                                    ),
                                  ),
                                ),
                                const SizedBox(width: 3),
                                Icon(BotSeatIcons.chevronDown, size: 12, color: p.muted),
                              ],
                            ),
                          ),
                        ),
                      ),
                      if (primaryDmChannelId != null) ...<Widget>[
                        const SizedBox(width: 6),
                        GestureDetector(
                          key: const ValueKey<String>('chat-header-return-primary'),
                          behavior: HitTestBehavior.opaque,
                          onTap: () => unawaited(_switchToSession(
                            bot: bot,
                            targetChannelId: primaryDmChannelId,
                            isSideChat: false,
                          )),
                          child: Container(
                            height: 28,
                            padding: const EdgeInsets.symmetric(horizontal: 10),
                            decoration: BoxDecoration(
                              color: p.surface.withValues(alpha: 0.95),
                              borderRadius: BorderRadius.circular(999),
                              border: Border.all(color: p.hairline, width: 0.75),
                            ),
                            child: Row(
                              mainAxisSize: MainAxisSize.min,
                              children: <Widget>[
                                Icon(BotSeatIcons.chevronLeft, size: 13, color: p.link),
                                const SizedBox(width: 2),
                                Text(
                                  s.backToPrimaryChat,
                                  style: theme.typography.caption.copyWith(
                                    fontSize: 11.5,
                                    fontWeight: uiWeight(FontWeight.w600),
                                    color: p.link,
                                  ),
                                ),
                              ],
                            ),
                          ),
                        ),
                        const SizedBox(width: 4),
                        GestureDetector(
                          key: const ValueKey<String>('chat-header-side-chat-actions'),
                          behavior: HitTestBehavior.opaque,
                          onTap: () => unawaited(showSideChatActionsSheet(
                            context,
                            botId: bot.id,
                            sideChat: activeSideChat,
                            onDeleted: () {
                              if (mounted) {
                                unawaited(_switchToSession(
                                  bot: bot,
                                  targetChannelId: primaryDmChannelId,
                                  isSideChat: false,
                                ));
                              }
                            },
                          )),
                          child: Container(
                            width: 28,
                            height: 28,
                            decoration: BoxDecoration(
                              color: p.card.withValues(alpha: 0.94),
                              shape: BoxShape.circle,
                              border: Border.all(color: p.hairline, width: 0.75),
                            ),
                            child: Icon(BotSeatIcons.dots, size: 14, color: p.text2),
                          ),
                        ),
                      ],
                    ],
                  ),
                ),
              if (activityExpanded)
                Positioned.fill(
                  child: GestureDetector(
                    key: const ValueKey<String>('composer-activity-backdrop'),
                    behavior: HitTestBehavior.translucent,
                    onTap: _collapseActivityPopover,
                    child: const SizedBox.expand(),
                  ),
                ),
              Positioned(
                left: 0,
                right: 0,
                bottom: 0,
                child: Align(
                  alignment: Alignment.bottomCenter,
                  child: ConstrainedBox(
                    constraints: BoxConstraints(maxWidth: layout.chatMaxWidth),
                    child: ChatComposer(
                      channelId: _activeChannelId,
                      draftKey: sessionCtx.draftKey,
                      legacyDraftKey: sessionCtx.legacyDraftKey,
                      placeholder: s.tr('询问 $placeholderTarget', 'Ask $placeholderTarget'),
                      streaming: _streaming || (controller.isLive && _activityRuns.isNotEmpty),
                      disabled: controller.enterpriseFailClosed,
                      onStopGeneration: _stopGeneration,
                      quote: _quote,
                      onClearQuote: () => setState(() => _quote = null),
                      draftStore: widget.draftStore,
                      mediaHooks: effectiveMediaHooks,
                      onManageStoragePlugins: widget.embeddedInShell && widget.onOpenPlugins != null
                          ? widget.onOpenPlugins
                          : () => Navigator.of(context).pushNamed(AppRoutes.plugins),
                      onSend: (sub) => _handleSend(controller, conv, sub),
                      aboveComposerPopup: aboveComposerPopup,
                  // Centered jump-to-bottom button shares the composer's backdrop group
                  // so steady state stays within the 2/3 live glass slot budget.
                  aboveComposerCenter: (_showScrollToBottom || (!_followStream && _streaming))
                      ? SizedBox(
                          width: 40,
                          height: 40,
                          child: GlassIconCapsuleButton(
                            key: const ValueKey<String>('chat-jump-bottom'),
                            icon: BotSeatIcons.arrowDown,
                            size: 40,
                            iconSize: 18,
                            semanticLabel: s.tr('回到底部', 'Scroll to bottom'),
                            onPressed: _jumpToBottom,
                          ),
                        )
                      : null,
                      aboveComposerTrailing: aboveComposerTrailing,
                    ),
                  ),
                ),
              ),
              if (exchangeOpen)
                Positioned.fill(
                  child: A2AExchangeSheet(
                    key: ValueKey<String>('a2a-sheet-${exchange.peerId ?? exchange.peerName ?? 'peer'}'),
                    selfBot: bot,
                    selfName: exchangeSelfName,
                    peerBot: exchangePeerBot,
                    peerName: exchangePeerName,
                    messages: exchangeMessages,
                    controller: controller,
                    formatIdleTimestamp: _formatIdleTimestamp,
                    closing: exchange.closing,
                    embeddedInShell: widget.embeddedInShell,
                    maxContentWidth: layout.chatMaxWidth,
                    onOpenAttachment: (att, bytes, gallery) =>
                        _openChatAttachment(att, bytes, gallery, controller),
                    onClose: () {
                      if (!mounted) return;
                      setState(() {
                        final cur = _activeA2aExchange;
                        if (cur != null) {
                          _activeA2aExchange = (
                            peerId: cur.peerId,
                            peerName: cur.peerName,
                            closing: true,
                          );
                        }
                      });
                    },
                    onExitCompleted: () {
                      if (!mounted) return;
                      setState(() => _activeA2aExchange = null);
                    },
                  ),
                ),
            ],
          ),
        );

    return PopScope(
      canPop: !activityExpanded && !exchangeOpen,
      onPopInvokedWithResult: (didPop, _) {
        if (didPop) return;
        if (exchangeOpen) {
          setState(() {
            final cur = _activeA2aExchange;
            if (cur != null) {
              _activeA2aExchange = (peerId: cur.peerId, peerName: cur.peerName, closing: true);
            }
          });
          return;
        }
        if (activityExpanded) {
          _collapseActivityPopover();
        }
      },
      child: widget.embeddedInShell ? chatBody : GlassBudgetScope(child: chatBody),
    );
  }

  /// Presentation blocks that the mockup merges into one wide bot bubble.
  static bool _isPresentationBlock(ChatMessage m) =>
      m.role == ChatRole.assistant &&
      (m.kind == ChatBlockKind.headline ||
          m.kind == ChatBlockKind.metrics ||
          m.kind == ChatBlockKind.barChart ||
          m.kind == ChatBlockKind.attachment);

  static const Duration _kIdleGap = Duration(minutes: 15);

  static bool _sameAuthorGroup(ChatMessage? prev, ChatMessage? next) {
    if (prev == null || next == null) return false;
    if (prev.kind == ChatBlockKind.timeDivider || next.kind == ChatBlockKind.timeDivider) return false;
    if (prev.role != next.role) return false;
    if (prev.role == ChatRole.assistant &&
        (prev.data['senderBotId']?.toString() ?? '') != (next.data['senderBotId']?.toString() ?? '')) {
      return false;
    }
    final prevAt = DateTime.tryParse(prev.data['createdAt']?.toString() ?? '');
    final nextAt = DateTime.tryParse(next.data['createdAt']?.toString() ?? '');
    if (prevAt != null && nextAt != null) {
      final diff = nextAt.difference(prevAt).abs();
      if (diff >= _kIdleGap) return false;
      final pLocal = prevAt.toLocal();
      final nLocal = nextAt.toLocal();
      if (pLocal.year != nLocal.year || pLocal.month != nLocal.month || pLocal.day != nLocal.day) {
        return false;
      }
    }
    return true;
  }

  static MessageGroupPosition _groupPosition(List<ChatMessage> messages, int index) {
    final withPrev = index > 0 && _sameAuthorGroup(messages[index - 1], messages[index]);
    final withNext = index + 1 < messages.length && _sameAuthorGroup(messages[index], messages[index + 1]);
    if (withPrev && withNext) return MessageGroupPosition.middle;
    if (withPrev) return MessageGroupPosition.last;
    if (withNext) return MessageGroupPosition.first;
    return MessageGroupPosition.single;
  }

  Future<void> _openChatAttachment(
    ChatAttachmentItem tapped,
    Uint8List? tappedBytes,
    List<ChatMessage> messages,
    AppController controller,
  ) async {
    if (tapped.isImage) {
      final gallery = <MediaItem>[];
      var initialIndex = 0;
      for (final msg in messages) {
        final atts = ChatAttachmentItem.parseList(msg.data['attachments']);
        for (final att in atts) {
          if (!att.isImage) continue;
          final resolved = att.bytes ?? controller.assetBytesFor(att.cacheKey);
          if (att.id == tapped.id && att.cacheKey == tapped.cacheKey) {
            initialIndex = gallery.length;
          }
          gallery.add(MediaItem(
            id: '${msg.id}:${att.id}',
            title: att.name,
            colors: const <Color>[Color(0xFF23262E), Color(0xFF3A3F4B)],
            kind: MediaItemKind.image,
            sha256: att.sha256,
            imageBytes: resolved,
          ));
        }
      }
      if (gallery.isEmpty) {
        gallery.add(MediaItem(
          id: tapped.id,
          title: tapped.name,
          colors: const <Color>[Color(0xFF23262E), Color(0xFF3A3F4B)],
          kind: MediaItemKind.image,
          sha256: tapped.sha256,
          imageBytes: tappedBytes,
        ));
      }
      await _openMedia(gallery, initialIndex);
      return;
    }
    if (tapped.isVideo) {
      await _openMedia(<MediaItem>[
        MediaItem(
          id: tapped.id,
          title: tapped.name,
          colors: const <Color>[Color(0xFF1A2232), Color(0xFF31415C)],
          kind: MediaItemKind.video,
          sha256: tapped.sha256,
          imageBytes: tappedBytes,
        ),
      ], 0);
      return;
    }
    final path = tapped.apiPath;
    await _openDocument(DocumentPreviewData(
      id: tapped.id,
      fileName: tapped.name,
      kind: DocumentPreviewKindX.fromFileName(tapped.name),
      fileBytes: tappedBytes,
      asset: path == null ? null : (cacheKey: tapped.cacheKey, apiPath: path),
    ));
  }

  ({String? senderName, String excerpt})? _resolveReplyPreview(
    ChatMessage msg,
    List<ChatMessage> messages,
    S s,
  ) {
    final raw = msg.data['replyTo'];
    if (raw is! Map) return null;
    final senderName = raw['senderName']?.toString();
    var excerpt = raw['excerpt']?.toString().trim() ?? '';
    if (excerpt.isEmpty) {
      final refId = raw['id']?.toString();
      if (refId != null && refId.isNotEmpty) {
        final target = messages.where((m) => m.id == refId).firstOrNull;
        if (target != null) {
          excerpt = target.text.resolve(s.locale).trim();
        }
      }
    }
    if (excerpt.isEmpty) return null;
    return (senderName: senderName, excerpt: excerpt);
  }

  static String _formatIdleTimestamp(DateTime dt, S s) {
    final local = dt.toLocal();
    final now = DateTime.now();
    final hh = local.hour.toString().padLeft(2, '0');
    final mm = local.minute.toString().padLeft(2, '0');
    final time = '$hh:$mm';
    final today = DateTime(now.year, now.month, now.day);
    final target = DateTime(local.year, local.month, local.day);
    final diffDays = today.difference(target).inDays;
    if (diffDays == 0) return s.tr('今天 $time', 'Today $time');
    if (diffDays == 1) return s.tr('昨天 $time', 'Yesterday $time');
    if (local.year == now.year) {
      return s.tr('${local.month}月${local.day}日 $time', '${local.month}/${local.day} $time');
    }
    return '${local.year}/${local.month}/${local.day} $time';
  }

  static String? _formatMessageTime(ChatMessage msg) {
    final dt = DateTime.tryParse(msg.data['createdAt']?.toString() ?? '');
    if (dt == null) return null;
    final local = dt.toLocal();
    final hh = local.hour.toString().padLeft(2, '0');
    final mm = local.minute.toString().padLeft(2, '0');
    return '$hh:$mm';
  }

  Future<void> _copyMessageText(String text) async {
    if (text.isEmpty) return;
    await Clipboard.setData(ClipboardData(text: text));
    playHaptic(HapticEffect.lightTap);
  }

  void _quoteMessage({required String messageId, required String author, required String excerpt}) {
    if (excerpt.isEmpty) return;
    playHaptic(HapticEffect.lightTap);
    setState(() => _quote = QuotedReply(messageId: messageId, author: author, excerpt: excerpt));
  }

  List<Widget> _buildThread(
    BuildContext context,
    List<ChatMessage> messages,
    S s,
    ConversationSummary? conv,
    AppController controller,
  ) {
    final timeline = collapseA2ATimeline(messages);
    final mainMessages = <ChatMessage>[
      for (final m in messages)
        if (!isA2AMessage(m)) m,
    ];
    final mainIndexById = <String, int>{
      for (var idx = 0; idx < mainMessages.length; idx++) mainMessages[idx].id: idx,
    };
    final d = BotSeatTheme.of(context).density;
    final out = <Widget>[];
    var i = 0;
    while (i < timeline.length) {
      final entry = timeline[i];
      if (entry is ChatMessageEntry && _isPresentationBlock(entry.message)) {
        final group = <ChatMessage>[];
        while (i < timeline.length) {
          final next = timeline[i];
          if (next is! ChatMessageEntry || !_isPresentationBlock(next.message)) break;
          group.add(next.message);
          i++;
        }
        final groupId = group.first.id;
        out.add(_BotBubble(
          key: ValueKey<String>('chat-msg-$groupId'),
          selected: _selectedMessageId == groupId,
          onLongPress: () => _showMessageActions(
            context,
            messageId: groupId,
            author: s.tr('机器人', 'Bot'),
            copyText: group.map((g) => g.text.resolve(s.locale)).where((t) => t.isNotEmpty).join('\n'),
          ),
          child: Column(
            crossAxisAlignment: CrossAxisAlignment.stretch,
            children: <Widget>[
              for (var j = 0; j < group.length; j++) ...<Widget>[
                if (j > 0) const SizedBox(height: 9),
                _buildPresentationBlock(group[j], s),
              ],
            ],
          ),
        ));
        out.add(const SizedBox(height: 18));
        continue;
      }

      final prevEntry = i > 0 ? timeline[i - 1] : null;
      final isCurrentDivider = entry is ChatMessageEntry && entry.message.kind == ChatBlockKind.timeDivider;
      final isPrevDivider = prevEntry is ChatMessageEntry && prevEntry.message.kind == ChatBlockKind.timeDivider;
      if (!isCurrentDivider && !isPrevDivider && shouldShowIdleGapTimestamps(prevEntry?.createdAt, entry.createdAt)) {
        final dt = DateTime.tryParse(entry.createdAt ?? '');
        if (dt != null) {
          if (out.isNotEmpty) out.add(const SizedBox(height: 4));
          out.add(ChatTimeDivider(label: _formatIdleTimestamp(dt, s)));
          out.add(const SizedBox(height: 10));
        }
      }

      if (entry is A2AActivityEntry) {
        final peerBot = entry.peerId != null ? controller.botById(entry.peerId!) : null;
        final peerName = peerBot?.name.resolve(s.locale) ??
            entry.peerName ??
            s.tr('另一个智能体', 'another agent');
        final canOpen = entry.peerKey != null;
        out.add(
          A2AActivityRow(
            key: ValueKey<String>('chat-a2a-${entry.id}'),
            count: entry.messages.length,
            direction: entry.direction,
            peerId: entry.peerId,
            peerName: peerName,
            peer: peerBot,
            peerImageBytes: controller.avatarBytesFor(peerBot?.avatarUrl),
            onOpen: canOpen
                ? () {
                    setState(() {
                      _activityPopoverExpanded = false;
                      _activeA2aExchange = (
                        peerId: entry.peerId,
                        peerName: peerName,
                        closing: false,
                      );
                    });
                  }
                : null,
          ),
        );
        out.add(SizedBox(height: d.chatMessageGap));
        i++;
        continue;
      }

      final msg = (entry as ChatMessageEntry).message;
      final mainIdx = mainIndexById[msg.id] ?? -1;
      final groupPos = mainIdx >= 0 ? _groupPosition(mainMessages, mainIdx) : MessageGroupPosition.single;
      final nextEntry = i + 1 < timeline.length ? timeline[i + 1] : null;
      final continuesNext = nextEntry is ChatMessageEntry && _sameAuthorGroup(msg, nextEntry.message);
      out.add(KeyedSubtree(
        key: ValueKey<String>('chat-msg-${msg.id}'),
        child: _buildMessageWidget(
          context,
          msg,
          s,
          messages: mainMessages,
          conv: conv,
          controller: controller,
          groupPosition: groupPos,
        ),
      ));
      final double rowSpacing;
      if (msg.kind == ChatBlockKind.timeDivider) {
        rowSpacing = d.chatTimeDividerGap;
      } else if (continuesNext) {
        rowSpacing = msg.role == ChatRole.assistant ? d.chatSameAuthorAssistantGap : d.chatSameAuthorUserGap;
      } else {
        rowSpacing = d.chatMessageGap;
      }
      out.add(SizedBox(height: rowSpacing));
      i++;
    }
    return out;
  }

  String _localized(ChatMessage msg, String key, S s) {
    final value = msg.data['${key}_${s.locale == AppLocale.zh ? 'zh' : 'en'}'] ??
        msg.data[s.locale == AppLocale.zh ? 'zh' : 'en'];
    return value is String ? value : '';
  }

  String _pair(Map<dynamic, dynamic> raw, S s) => ((s.locale == AppLocale.zh ? raw['zh'] : raw['en']) as String?) ?? '';

  Widget _buildPresentationBlock(ChatMessage msg, S s) {
    final text = msg.text.resolve(s.locale);
    switch (msg.kind) {
      case ChatBlockKind.headline:
        final body = _localized(msg, 'body', s);
        return PresentationHeadline(title: text, body: body.isEmpty ? null : body);
      case ChatBlockKind.metrics:
        return MetricCardsGrid(
          items: <MetricItem>[
            for (final raw in ((msg.data['items'] as List?) ?? const <Object?>[]).whereType<Map>())
              MetricItem((raw['value'] as String?) ?? '', _pair(raw, s)),
          ],
        );
      case ChatBlockKind.barChart:
        final unit = _localized(msg, 'unit', s);
        return BarChartCard(
          title: text,
          unit: unit.isEmpty ? null : unit,
          bars: <ChartBar>[
            for (final raw in ((msg.data['bars'] as List?) ?? const <Object?>[]).whereType<Map>())
              ChartBar(
                (raw['label'] as String?) ?? '',
                ((raw['value'] as num?) ?? 0).toDouble(),
                highlight: raw['highlight'] == true,
              ),
          ],
        );
      case ChatBlockKind.attachment:
        final kind = msg.data['kind'] as String?;
        return AttachmentFileCard(
          key: ValueKey<String>('chat-attachment-${msg.id}'),
          fileName: text,
          meta: _pair(msg.data, s),
          kind: kind == 'pdf' ? DocumentPreviewKind.pdf : DocumentPreviewKindX.fromFileName(text),
          onTap: () => _openDocument(DocumentSamples.forAttachment(text, kind, s.locale)),
        );
      case ChatBlockKind.text:
      case ChatBlockKind.toolSummary:
      case ChatBlockKind.question:
      case ChatBlockKind.timeDivider:
        return MarkdownView(data: text);
    }
  }

  Widget _buildMessageWidget(
    BuildContext context,
    ChatMessage msg,
    S s, {
    required List<ChatMessage> messages,
    required ConversationSummary? conv,
    required AppController controller,
    required MessageGroupPosition groupPosition,
  }) {
    final text = msg.text.resolve(s.locale);
    if (msg.kind == ChatBlockKind.timeDivider) return ChatTimeDivider(label: text);
    final attachments = ChatAttachmentItem.parseList(msg.data['attachments']);
    final caption = attachmentCaption(text, attachments);
    final replyPreview = _resolveReplyPreview(msg, messages, s);

    if (msg.role == ChatRole.user) {
      final copyText = caption.isNotEmpty ? caption : attachments.map((a) => a.name).join('\n');
      void handleLongPress() => _showMessageActions(
            context,
            messageId: msg.id,
            author: s.tr('我', 'Me'),
            copyText: copyText,
          );
      final Widget body;
      if (attachments.isNotEmpty) {
        body = MessageAttachmentsBlock(
          attachments: attachments,
          role: ChatRole.user,
          selected: _selectedMessageId == msg.id,
          onOpenAttachment: (att, bytes) => _openChatAttachment(att, bytes, messages, controller),
          onLongPress: handleLongPress,
          renderBubble: caption.isNotEmpty
              ? (media) => UserMessageBubble(
                    text: caption,
                    media: media,
                    groupPosition: groupPosition,
                    status: UserMessageStatus.sent,
                    selected: _selectedMessageId == msg.id,
                    onLongPress: handleLongPress,
                  )
              : null,
        );
      } else {
        body = UserMessageBubble(
          text: text,
          groupPosition: groupPosition,
          status: UserMessageStatus.sent,
          selected: _selectedMessageId == msg.id,
          onLongPress: handleLongPress,
        );
      }
      if (replyPreview == null) return body;
      return Column(
        crossAxisAlignment: CrossAxisAlignment.end,
        mainAxisSize: MainAxisSize.min,
        children: <Widget>[
          MessageReplyPreviewHeader(
            senderName: replyPreview.senderName,
            excerpt: replyPreview.excerpt,
            alignRight: true,
          ),
          body,
        ],
      );
    }
    if (msg.role == ChatRole.tool || msg.kind == ChatBlockKind.toolSummary) {
      final detail = _localized(msg, 'detail', s);
      return Align(
        alignment: Alignment.centerLeft,
        child: ToolCallRow(summary: text, detail: detail.isEmpty ? null : detail),
      );
    }
    if (msg.kind == ChatBlockKind.question) return _buildQuestion(msg, s);
    if (_isPresentationBlock(msg)) {
      return _BotBubble(
        selected: _selectedMessageId == msg.id,
        onContextMenu: (anchor) => _showMessageActions(
          context,
          messageId: msg.id,
          author: s.tr('机器人', 'Bot'),
          copyText: text,
          anchor: anchor,
        ),
        child: _buildPresentationBlock(msg, s),
      );
    }
    final card = msg.data['card'];
    if (card is String && card != RichCardType.markdown) return _buildRichCard(msg, card, s);

    final isAssistant = msg.role == ChatRole.assistant;
    final startsGroup = groupPosition == MessageGroupPosition.single || groupPosition == MessageGroupPosition.first;
    final showGroupSender = isAssistant && (conv?.isGroup ?? false) && startsGroup;
    BotProfile? senderBot;
    if (isAssistant) {
      final senderBotId = msg.data['senderBotId']?.toString();
      if (senderBotId != null && senderBotId.isNotEmpty) {
        senderBot = controller.botById(senderBotId);
      }
      senderBot ??= (conv != null && conv.botIds.isNotEmpty) ? controller.botById(conv.botIds.first) : null;
    }
    final authorName = isAssistant
        ? (senderBot?.name.resolve(s.locale) ?? s.tr('机器人', 'Bot'))
        : s.tr('系统', 'System');

    final rawPresentation = msg.data['presentation'];
    final hasPresentation = rawPresentation is Map;
    final hasBubbleContent = hasPresentation || caption.isNotEmpty;
    final copyText = caption.isNotEmpty ? caption : attachments.map((a) => a.name).join('\n');
    void handleBotLongPress([Offset? anchor]) => _showMessageActions(
          context,
          messageId: msg.id,
          author: authorName,
          copyText: copyText,
          anchor: anchor,
        );

    Widget buildBotBody(Widget? media) {
      final children = <Widget>[
        if (media != null) media,
        if (media != null && hasBubbleContent) const SizedBox(height: 8),
        if (hasPresentation)
          RichPresentationView(presentation: Map<String, dynamic>.from(rawPresentation))
        else if (caption.isNotEmpty)
          MarkdownView(data: caption, enableRichBlocks: true),
      ];
      return _BotBubble(
        selected: _selectedMessageId == msg.id,
        onContextMenu: handleBotLongPress,
        child: children.length == 1
            ? children.first
            : Column(
                crossAxisAlignment: CrossAxisAlignment.stretch,
                mainAxisSize: MainAxisSize.min,
                children: children,
              ),
      );
    }

    final Widget mainContent = attachments.isNotEmpty
        ? MessageAttachmentsBlock(
            attachments: attachments,
            role: ChatRole.assistant,
            selected: _selectedMessageId == msg.id,
            onOpenAttachment: (att, bytes) => _openChatAttachment(att, bytes, messages, controller),
            onLongPress: handleBotLongPress,
            renderBubble: hasBubbleContent ? buildBotBody : null,
          )
        : buildBotBody(null);

    final timeLabel = isAssistant ? _formatMessageTime(msg) : null;
    if (!isAssistant && !showGroupSender && replyPreview == null) return mainContent;

    return Column(
      crossAxisAlignment: CrossAxisAlignment.start,
      mainAxisSize: MainAxisSize.min,
      children: <Widget>[
        if (showGroupSender && senderBot != null)
          GroupBotSenderHeader(
            name: authorName,
            avatar: BotAvatar(
              spec: senderBot.avatar,
              size: 22,
              imageBytes: controller.avatarBytesFor(senderBot.avatarUrl),
            ),
          ),
        if (replyPreview != null)
          MessageReplyPreviewHeader(
            senderName: replyPreview.senderName,
            excerpt: replyPreview.excerpt,
            alignRight: false,
          ),
        mainContent,
        if (isAssistant)
          _BotMessageActionBar(
            key: ValueKey<String>('chat-msg-actions-${msg.id}'),
            copyLabel: s.tr('复制文本', 'Copy text'),
            replyLabel: s.tr('引用回复', 'Reply with quote'),
            timeLabel: timeLabel,
            onCopy: copyText.isNotEmpty ? () => unawaited(_copyMessageText(copyText)) : null,
            onReply: copyText.isNotEmpty
                ? () => _quoteMessage(messageId: msg.id, author: authorName, excerpt: copyText)
                : null,
          ),
      ],
    );
  }

  Widget _buildQuestion(ChatMessage msg, S s) {
    final options = <String>[
      for (final raw in ((msg.data['options'] as List?) ?? const <Object?>[]).whereType<Map>()) _pair(raw, s),
    ];
    final hint = _localized(msg, 'hint', s);
    return Align(
      alignment: Alignment.centerLeft,
      child: QuestionCard(
        key: ValueKey<String>('question-${msg.id}'),
        prompt: msg.text.resolve(s.locale),
        options: options,
        hint: hint.isEmpty ? null : hint,
        onSubmit: (selected, custom) {
          ChatEventLog.instance.record('question.submitted:${msg.id}');
          final answer = (custom != null && custom.trim().isNotEmpty) ? custom.trim() : selected.join('、');
          if (answer.isNotEmpty) AppScope.of(context).sendMessage(_activeChannelId, answer);
        },
      ),
    );
  }

  Widget _buildRichCard(ChatMessage msg, String card, S s) {
    final title = msg.text.resolve(s.locale);
    final Widget child;
    switch (card) {
      case RichCardType.userForm:
        child = UserFormCard(
          key: ValueKey<String>('form-${msg.id}'),
          title: title,
          fields: <FormFieldSpec>[
            for (final raw in ((msg.data['fields'] as List?) ?? const <Object?>[]).whereType<Map>())
              FormFieldSpec(
                key: (raw['key'] as String?) ?? '',
                label: _pair(raw, s),
                type: FormFieldType.values.firstWhere(
                  (t) => t.name == raw['type'],
                  orElse: () => FormFieldType.text,
                ),
                required: raw['required'] == true,
                options: <String>[
                  for (final o in ((raw['options'] as List?) ?? const <Object?>[]).whereType<String>())
                    () {
                      final parts = o.split('|');
                      return s.locale == AppLocale.zh || parts.length < 2 ? parts.first : parts[1];
                    }(),
                ],
              ),
          ],
          // Only field keys are logged; values never leave the card here.
          onSubmit: (values) => ChatEventLog.instance.record('form.submitted:${values.keys.join(',')}'),
        );
      case RichCardType.processSecrets:
        child = SecretCredentialCard(
          key: ValueKey<String>('secrets-${msg.id}'),
          title: title,
          fields: <SecretFieldSpec>[
            for (final raw in ((msg.data['fields'] as List?) ?? const <Object?>[]).whereType<Map>())
              SecretFieldSpec(key: (raw['key'] as String?) ?? '', label: _pair(raw, s)),
          ],
          log: ChatEventLog.instance,
          // Secret values go straight to the transport; never logged or drafted.
          onSubmit: (secrets) => ChatEventLog.instance.record('secrets.submitted:${secrets.length}'),
        );
      case RichCardType.draftReview:
        child = DraftReviewCard(
          key: ValueKey<String>('draft-${msg.id}'),
          title: title,
          channel: (msg.data['channel'] as String?) ?? 'email',
          recipient: (msg.data['to'] as String?) ?? '',
          subject: _localized(msg, 'subject', s),
          body: _localized(msg, 'body', s),
          onApprove: (_) => ChatEventLog.instance.record('draft.approved:${msg.id}'),
          onReject: () => ChatEventLog.instance.record('draft.rejected:${msg.id}'),
        );
      case RichCardType.screenTakeover:
        child = ScreenTakeoverCard(
          key: ValueKey<String>('takeover-${msg.id}'),
          title: title,
          site: (msg.data['site'] as String?) ?? '',
          detail: _localized(msg, 'detail', s),
          onTakeover: () => ChatEventLog.instance.record('screen.takeover:${msg.id}'),
          onDone: () => ChatEventLog.instance.record('screen.released:${msg.id}'),
        );
      case RichCardType.mediaMap:
        final eta = _localized(msg, 'eta', s);
        child = MediaMapCard(
          key: ValueKey<String>('map-${msg.id}'),
          title: title,
          address: _localized(msg, 'address', s),
          eta: eta.isEmpty ? null : eta,
        );
      case RichCardType.webhookSecretApproval:
        final approvalId = (msg.data['approvalId'] as String?) ?? '';
        final controller = AppScope.read(context);
        final live = LiveBackendService.maybeOf(controller);
        child = WebhookSecretApprovalCard(
          key: ValueKey<String>('webhook-secret-${msg.id}'),
          routineName: (msg.data['routineName'] as String?) ?? '',
          callbackUrl: (msg.data['callbackUrl'] as String?) ?? '',
          reason: (msg.data['reason'] as String?) ?? '',
          initialState: (msg.data['cardState'] as String?) ?? 'pending',
          onApprove: approvalId.isEmpty
              ? null
              : () async {
                  if (controller.isLive && live != null) {
                    await live.approveApprovalRequest(approvalId, grantMode: 'once');
                    await live.loadChannelHistory(_activeChannelId);
                  }
                },
          onDeny: approvalId.isEmpty
              ? null
              : () async {
                  if (controller.isLive && live != null) {
                    await live.denyApprovalRequest(approvalId);
                    await live.loadChannelHistory(_activeChannelId);
                  }
                },
        );
      case RichCardType.images:
        final items = MediaSamples.snapshots();
        child = _BotBubble(
          child: ImageThumbnailStrip(
            key: ValueKey<String>('images-${msg.id}'),
            title: title,
            items: items,
            onOpen: (i) => _openMedia(items, i),
          ),
        );
      default:
        child = _BotBubble(child: MarkdownView(data: title));
    }
    return Align(alignment: Alignment.centerLeft, child: child);
  }
}

/// Frameless assistant message container matching desktop `chat-transcript.css`:
/// completely transparent with zero bubble background by default, smoothly
/// highlighting in soft light gray ONLY while long-pressed & selected.
class _BotBubble extends StatelessWidget {
  const _BotBubble({
    super.key,
    required this.child,
    this.selected = false,
    this.onLongPress,
    this.onContextMenu,
  });

  final Widget child;
  final bool selected;
  final VoidCallback? onLongPress;
  final ValueChanged<Offset>? onContextMenu;

  @override
  Widget build(BuildContext context) {
    final theme = BotSeatTheme.of(context);
    final selectedBg = theme.isDark ? const Color(0x14F5F5F5) : const Color(0x0F1C1C1C);
    final content = AnimatedContainer(
      duration: const Duration(milliseconds: 140),
      width: double.infinity,
      padding: selected ? const EdgeInsets.fromLTRB(10, 8, 10, 8) : const EdgeInsets.symmetric(vertical: 4),
      decoration: BoxDecoration(
        color: selected ? selectedBg : const Color(0x00000000),
        borderRadius: BorderRadius.circular(12),
      ),
      child: child,
    );
    if (onLongPress == null && onContextMenu == null) return content;
    return GestureDetector(
      behavior: HitTestBehavior.opaque,
      onLongPress: onContextMenu == null ? onLongPress : null,
      onLongPressStart: onContextMenu == null ? null : (d) => onContextMenu!(d.globalPosition),
      onSecondaryTapDown: onContextMenu == null ? null : (d) => onContextMenu!(d.globalPosition),
      child: content,
    );
  }
}

/// Persistent low-contrast action and timestamp bar placed beneath frameless assistant messages.
/// Visually anchors the end of each message so consecutive bot replies are clearly separated.
class _BotMessageActionBar extends StatelessWidget {
  const _BotMessageActionBar({
    super.key,
    required this.copyLabel,
    required this.replyLabel,
    this.timeLabel,
    this.onCopy,
    this.onReply,
  });

  final String copyLabel;
  final String replyLabel;
  final String? timeLabel;
  final VoidCallback? onCopy;
  final VoidCallback? onReply;

  @override
  Widget build(BuildContext context) {
    final hasActions = onCopy != null || onReply != null;
    final hasTime = timeLabel != null && timeLabel!.isNotEmpty;
    if (!hasActions && !hasTime) return const SizedBox.shrink();
    final theme = BotSeatTheme.of(context);
    final muted = theme.palette.muted.withValues(alpha: 0.72);

    return Padding(
      padding: const EdgeInsets.only(top: 1),
      child: Row(
        mainAxisSize: MainAxisSize.min,
        crossAxisAlignment: CrossAxisAlignment.center,
        children: <Widget>[
          if (onCopy != null)
            _BotActionIconButton(
              icon: BotSeatIcons.copy,
              label: copyLabel,
              color: muted,
              trailingGap: onReply != null ? 10 : (hasTime ? 7 : 0),
              onTap: onCopy!,
            ),
          if (onReply != null)
            _BotActionIconButton(
              icon: BotSeatIcons.reply,
              label: replyLabel,
              color: muted,
              trailingGap: hasTime ? 7 : 0,
              onTap: onReply!,
            ),
          if (hasTime) ...<Widget>[
            if (hasActions)
              Padding(
                padding: const EdgeInsets.only(right: 7),
                child: Text(
                  '·',
                  style: TextStyle(
                    fontSize: 11.5,
                    height: 1.2,
                    color: muted.withValues(alpha: 0.7),
                  ),
                ),
              ),
            Text(
              timeLabel!,
              style: TextStyle(
                fontSize: 11.5,
                height: 1.2,
                color: muted,
                fontFeatures: const <FontFeature>[FontFeature.tabularFigures()],
              ),
            ),
          ],
        ],
      ),
    );
  }
}

class _BotActionIconButton extends StatelessWidget {
  const _BotActionIconButton({
    required this.icon,
    required this.label,
    required this.color,
    required this.trailingGap,
    required this.onTap,
  });

  final IconData icon;
  final String label;
  final Color color;
  final double trailingGap;
  final VoidCallback onTap;

  @override
  Widget build(BuildContext context) {
    return Semantics(
      button: true,
      label: label,
      child: GestureDetector(
        behavior: HitTestBehavior.opaque,
        onTap: onTap,
        child: Padding(
          padding: EdgeInsets.fromLTRB(0, 6, trailingGap, 6),
          child: Icon(icon, size: 14, color: color),
        ),
      ),
    );
  }
}

/// Reversed message list. Owns the keyboard / safe-area dependent padding so keyboard animation
/// frames rebuild only this widget; [items] keeps the same widget instances across those frames,
/// so the visible message subtrees are not rebuilt.
class _ChatThreadList extends StatelessWidget {
  const _ChatThreadList({
    required this.controller,
    required this.items,
    this.maxContentWidth = double.infinity,
    this.extraTop = 0,
    required this.extraBottom,
  });

  final ScrollController controller;
  final List<Widget> items;
  final double maxContentWidth;
  final double extraTop;
  final double extraBottom;

  @override
  Widget build(BuildContext context) {
    final safe = MediaQuery.paddingOf(context);
    final keyboardInset = MediaQuery.viewInsetsOf(context).bottom;
    final bottomClearance = math.max(keyboardInset, safe.bottom);
    return LayoutBuilder(
      builder: (context, constraints) {
        final baseSidePad = BotSeatMetrics.pagePaddingX + 2;
        final extraSide = maxContentWidth.isFinite && constraints.maxWidth > maxContentWidth
            ? (constraints.maxWidth - maxContentWidth) / 2
            : 0.0;
        final sidePad = baseSidePad + extraSide;
        return ScrollEdgeFeather.underBars(
          context,
          hasBottomBar: true,
          child: ListView.builder(
            key: const ValueKey<String>('chat-thread'),
            controller: controller,
            reverse: true,
            keyboardDismissBehavior: ScrollViewKeyboardDismissBehavior.onDrag,
            padding: EdgeInsets.fromLTRB(
              sidePad,
              BotSeatMetrics.contentTop(safe) + 12 + extraTop,
              sidePad,
              bottomClearance + BotSeatMetrics.bottomBarSafeGap + BotSeatMetrics.bottomBarHeight + 44 + extraBottom,
            ),
            itemCount: items.length,
            itemBuilder: (context, index) => items[index],
          ),
        );
      },
    );
  }
}

/// Thin home-indicator / keyboard-edge veil that follows the keyboard (zero live-blur cost).
class _KeyboardBottomVeil extends StatelessWidget {
  const _KeyboardBottomVeil({required this.color});

  final Color color;

  @override
  Widget build(BuildContext context) {
    final keyboardInset = MediaQuery.viewInsetsOf(context).bottom;
    final safeBottom = MediaQuery.paddingOf(context).bottom;
    return Positioned(
      left: 0,
      right: 0,
      bottom: keyboardInset,
      height: keyboardInset > 0 ? 6 : safeBottom + 6,
      child: IgnorePointer(
        child: DecoratedBox(
          decoration: BoxDecoration(
            gradient: LinearGradient(
              begin: Alignment.bottomCenter,
              end: Alignment.topCenter,
              colors: <Color>[color.withValues(alpha: 0.75), color.withValues(alpha: 0)],
            ),
          ),
        ),
      ),
    );
  }
}
