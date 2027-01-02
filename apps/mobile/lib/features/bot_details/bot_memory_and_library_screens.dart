import 'dart:async';

import 'package:botseat_mobile/design_system/design_system.dart';
import 'package:botseat_mobile/features/outcomes/library_tab.dart' show openLibraryEntry;
import 'package:botseat_mobile/l10n/app_strings.dart';
import 'package:botseat_mobile/live/live_backend_service.dart';
import 'package:botseat_mobile/state/app_state.dart';
import 'package:flutter/widgets.dart';

import '../settings/shell_kit.dart';

/// `/bot/:id/memory` — scoped/tiered Bot Memory list + Spec 005.2 Memory
/// Curation & Dream Review connected to real backend endpoints:
/// - `GET / POST / DELETE /api/v0/bots/{id}/memories`
/// - `GET / PATCH /api/v0/bots/{id}/memory-curation`
/// - `POST /api/v0/bots/{id}/memory-curation/run`
/// - `GET /api/v0/bots/{id}/dreams` & `POST /api/v0/bots/{id}/dreams/{rid}/review`
class BotMemoryScreen extends StatefulWidget {
  const BotMemoryScreen({super.key, required this.botId});

  final String botId;

  @override
  State<BotMemoryScreen> createState() => _BotMemoryScreenState();
}

class _BotMemoryScreenState extends State<BotMemoryScreen> {
  MemoryKind? _kindFilter;
  bool _loading = false;
  bool _busyAction = false;
  String? _statusMessage;
  bool _statusIsError = false;

  bool _dreamReviewMode = true;
  String? _pendingDreamId;
  List<LiveDreamProposal> _liveProposals = const <LiveDreamProposal>[];
  List<LiveDreamSummary> _recentDreams = const <LiveDreamSummary>[];

  // Offline preview-only proposals used only when `controller.isLive == false`.
  final List<LocalizedText> _previewProposals = <LocalizedText>[
    const LocalizedText(
      '合并 3 条关于「年付折扣与 SSO 合规优先」的长期采购偏好',
      'Merge 3 long-term procurement preferences about annual discounts and SSO compliance',
    ),
    const LocalizedText(
      '归档已过期的 2025 Q4 差旅预算约束（保留入梦前快照）',
      'Archive the expired 2025 Q4 travel budget constraint (pre-dream snapshot kept)',
    ),
  ];

  @override
  void initState() {
    super.initState();
    WidgetsBinding.instance.addPostFrameCallback((_) {
      if (mounted) _loadFromBackend();
    });
  }

  Future<void> _loadFromBackend() async {
    final controller = AppScope.read(context);
    final live = LiveBackendService.maybeOf(controller);
    if (!controller.isLive || live == null) return;
    setState(() {
      _loading = true;
      _statusMessage = null;
      _statusIsError = false;
    });
    try {
      await live.loadBotMemories(widget.botId);
      final curation = await live.loadMemoryCurationAndDreams(widget.botId);
      if (!mounted) return;
      setState(() {
        _dreamReviewMode = curation.reviewMode;
        _pendingDreamId = curation.pendingDreamId;
        _liveProposals = List<LiveDreamProposal>.of(curation.pendingProposals);
        _recentDreams = List<LiveDreamSummary>.of(curation.recentDreams);
      });
    } catch (err) {
      if (!mounted) return;
      setState(() {
        _statusMessage = FfiSignInDelegate.formatMobileError(err);
        _statusIsError = true;
      });
    } finally {
      if (mounted) setState(() => _loading = false);
    }
  }

  Future<void> _toggleReviewMode(bool reviewMode) async {
    final controller = AppScope.read(context);
    final live = LiveBackendService.maybeOf(controller);
    setState(() => _dreamReviewMode = reviewMode);
    if (!controller.isLive || live == null) return;
    try {
      await live.setMemoryCurationApplyMode(widget.botId, reviewMode: reviewMode);
    } catch (err) {
      if (!mounted) return;
      setState(() {
        _dreamReviewMode = !reviewMode;
        _statusMessage = FfiSignInDelegate.formatMobileError(err);
        _statusIsError = true;
      });
    }
  }

  Future<void> _runCurationNow() async {
    final controller = AppScope.read(context);
    final live = LiveBackendService.maybeOf(controller);
    final s = S.of(context);
    if (!controller.isLive || live == null) {
      setState(() {
        _statusMessage = s.tr('已触发整理任务', 'Curation triggered');
        _statusIsError = false;
      });
      return;
    }
    setState(() {
      _busyAction = true;
      _statusMessage = null;
      _statusIsError = false;
    });
    try {
      final result = await live.runMemoryCurationNow(widget.botId);
      if (!mounted) return;
      final label = result.startsWith('skipped:')
          ? s.tr('本次已跳过整理（当前记忆无需合并或尚无新对话）', 'Skipped curation (no new changes to consolidate)')
          : s.tr('已加入后台记忆整理队列', 'Memory curation queued');
      setState(() {
        _statusMessage = label;
        _statusIsError = false;
      });
      await _loadFromBackend();
    } catch (err) {
      if (!mounted) return;
      setState(() {
        _statusMessage = FfiSignInDelegate.formatMobileError(err);
        _statusIsError = true;
      });
    } finally {
      if (mounted) setState(() => _busyAction = false);
    }
  }

  Future<void> _acceptLiveProposal(int index) async {
    final controller = AppScope.read(context);
    final live = LiveBackendService.maybeOf(controller);
    final dreamId = _pendingDreamId;
    if (live == null || dreamId == null || index < 0 || index >= _liveProposals.length) return;
    final op = _liveProposals[index];
    setState(() => _busyAction = true);
    try {
      await live.reviewDream(widget.botId, dreamId, decision: 'apply', operationIds: <String>[op.id]);
      await _loadFromBackend();
    } catch (err) {
      if (!mounted) return;
      setState(() {
        _statusMessage = FfiSignInDelegate.formatMobileError(err);
        _statusIsError = true;
      });
    } finally {
      if (mounted) setState(() => _busyAction = false);
    }
  }

  Future<void> _rejectLiveProposal(int index) async {
    if (index < 0 || index >= _liveProposals.length) return;
    setState(() {
      _liveProposals = <LiveDreamProposal>[..._liveProposals]..removeAt(index);
    });
    if (_liveProposals.isEmpty && _pendingDreamId != null) {
      await _abandonLiveDream();
    }
  }

  Future<void> _abandonLiveDream() async {
    final controller = AppScope.read(context);
    final live = LiveBackendService.maybeOf(controller);
    final dreamId = _pendingDreamId;
    if (live == null || dreamId == null) return;
    setState(() => _busyAction = true);
    try {
      await live.reviewDream(widget.botId, dreamId, decision: 'discard');
      await _loadFromBackend();
    } catch (err) {
      if (!mounted) return;
      setState(() {
        _statusMessage = FfiSignInDelegate.formatMobileError(err);
        _statusIsError = true;
      });
    } finally {
      if (mounted) setState(() => _busyAction = false);
    }
  }

  Future<void> _deleteMemory(BotMemory memory) async {
    final controller = AppScope.read(context);
    final live = LiveBackendService.maybeOf(controller);
    if (!controller.isLive || live == null) {
      controller.removeMemory(memory.id);
      return;
    }
    try {
      await live.deleteBotMemory(widget.botId, memory.id);
    } catch (err) {
      if (!mounted) return;
      setState(() {
        _statusMessage = FfiSignInDelegate.formatMobileError(err);
        _statusIsError = true;
      });
    }
  }

  Future<void> _openAddMemorySheet(BuildContext context) async {
    final s = S.of(context);
    final controller = AppScope.read(context);
    final live = LiveBackendService.maybeOf(controller);
    final textCtrl = TextEditingController();
    var selectedKind = MemoryKind.preference;

    final confirmed = await showLiquidGlassSheet<bool>(
      context: context,
      detents: const <double>[0.48],
      builder: (sheetCtx) => StatefulBuilder(
        builder: (sheetCtx, setSheetState) => ShellSheetBody(
          title: s.tr('新增记忆', 'Add memory'),
          children: <Widget>[
            Padding(
              padding: const EdgeInsets.symmetric(horizontal: 14),
              child: Wrap(
                spacing: 8,
                children: <Widget>[
                  for (final kind in MemoryKind.values)
                    ChipPill(
                      label: _kindLabel(kind, s),
                      selected: selectedKind == kind,
                      onTap: () => setSheetState(() => selectedKind = kind),
                    ),
                ],
              ),
            ),
            const SizedBox(height: 10),
            ShellTextField(
              fieldKey: const ValueKey<String>('memory-add-input'),
              controller: textCtrl,
              label: s.tr('记忆内容', 'Memory fact'),
              placeholder: s.tr('例如：周报用中文，结论先行', 'e.g. Keep summaries concise with sources'),
              maxLines: 3,
            ),
            const SizedBox(height: 12),
            Padding(
              padding: const EdgeInsets.symmetric(horizontal: 14),
              child: PrimaryActionPill(
                key: const ValueKey<String>('memory-add-save'),
                label: s.tr('保存记忆', 'Save memory'),
                expand: true,
                onPressed: () {
                  if (textCtrl.text.trim().isEmpty) return;
                  Navigator.of(sheetCtx).pop(true);
                },
              ),
            ),
          ],
        ),
      ),
    );
    final fact = textCtrl.text.trim();
    textCtrl.dispose();
    if (confirmed != true || fact.isEmpty || !mounted) return;

    setState(() => _busyAction = true);
    try {
      if (controller.isLive && live != null) {
        await live.addBotMemory(widget.botId, fact: fact, kind: selectedKind);
      } else {
        controller.addMemory(
          BotMemory(
            id: 'mem-${DateTime.now().microsecondsSinceEpoch}',
            botId: widget.botId,
            kind: selectedKind,
            text: LocalizedText.same(fact),
          ),
        );
      }
      if (!mounted) return;
      setState(() {
        _statusMessage = s.tr('已写入记忆', 'Memory saved');
        _statusIsError = false;
      });
    } catch (err) {
      if (!mounted) return;
      setState(() {
        _statusMessage = FfiSignInDelegate.formatMobileError(err);
        _statusIsError = true;
      });
    } finally {
      if (mounted) setState(() => _busyAction = false);
    }
  }

  String _kindLabel(MemoryKind kind, S s) {
    switch (kind) {
      case MemoryKind.preference:
        return s.tr('画像偏好', 'Profile');
      case MemoryKind.fact:
        return s.tr('事实记录', 'Log');
      case MemoryKind.rule:
        return s.tr('笔记规则', 'Note');
    }
  }

  @override
  Widget build(BuildContext context) {
    final controller = AppScope.of(context);
    final s = S.of(context);
    final theme = BotSeatTheme.of(context);
    final bot = controller.botById(widget.botId) ?? controller.bots.firstOrNull;
    final botId = bot?.id ?? widget.botId;
    final botName = bot?.name.resolve(s.locale) ?? s.tr('机器人', 'Bot');
    final items = controller.memoriesFor(botId).where((m) => _kindFilter == null || m.kind == _kindFilter).toList();
    final isLive = controller.isLive;

    final embedded = EmbeddedPaneHost.maybeOf(context)?.embedded ?? false;
    return ShellPage(
      title: s.tr('$botName · 记忆', '$botName · Memory'),
      trailing: <Widget>[
        if (embedded)
          PaneHeaderIconButton(
            key: const ValueKey<String>('memory-add-btn'),
            icon: BotSeatIcons.plus,
            semanticLabel: s.tr('新增记忆', 'Add memory'),
            onPressed: _busyAction ? null : () => _openAddMemorySheet(context),
          )
        else
          GlassIconCapsuleButton(
            key: const ValueKey<String>('memory-add-btn'),
            icon: BotSeatIcons.plus,
            semanticLabel: s.tr('新增记忆', 'Add memory'),
            onPressed: _busyAction ? null : () => _openAddMemorySheet(context),
          ),
      ],
      children: <Widget>[
        if (_statusMessage != null)
          ShellNotice(
            tone: _statusIsError ? NoticeTone.danger : NoticeTone.info,
            message: _statusMessage!,
          ),
        SingleChildScrollView(
          scrollDirection: Axis.horizontal,
          padding: const EdgeInsets.fromLTRB(16, 4, 16, 10),
          child: Row(
            children: <Widget>[
              for (final entry in <(MemoryKind?, String)>[
                (null, s.tr('全部', 'All')),
                for (final kind in MemoryKind.values) (kind, _kindLabel(kind, s)),
              ]) ...<Widget>[
                ChipPill(
                  label: entry.$2,
                  selected: _kindFilter == entry.$1,
                  onTap: () => setState(() => _kindFilter = entry.$1),
                ),
                const SizedBox(width: 8),
              ],
            ],
          ),
        ),
        GroupedSection(
          header: s.tr('梦境复盘与记忆整理', 'MEMORY CURATION & DREAM REVIEW'),
          children: <Widget>[
            GroupedRow(
              title: s.tr('整理模式', 'Curation Mode'),
              subtitle: _dreamReviewMode
                  ? s.tr('审阅模式：逐项采纳或放弃整场梦', 'Review mode: accept per item or abandon')
                  : s.tr('自动模式：定时整理并保留入梦前快照', 'Auto mode with pre-dream snapshot'),
              trailing: CapsuleToggle(
                value: _dreamReviewMode,
                onChanged: _toggleReviewMode,
              ),
            ),
            GroupedRow(
              key: const ValueKey<String>('memory-run-curation'),
              icon: BotSeatIcons.sparkle,
              title: _busyAction ? s.tr('正在触发整理…', 'Running curation…') : s.tr('立即整理记忆', 'Run curation now'),
              subtitle: s.tr('从最近对话归纳长期记忆并保留回退快照', 'Consolidate recent conversations with snapshot'),
              showChevron: true,
              onTap: _busyAction ? null : _runCurationNow,
            ),
            if (isLive) ...<Widget>[
              for (var i = 0; i < _liveProposals.length; i++)
                Padding(
                  key: ValueKey<String>('dream-proposal-$i'),
                  padding: const EdgeInsets.fromLTRB(14, 10, 14, 10),
                  child: Column(
                    crossAxisAlignment: CrossAxisAlignment.start,
                    children: <Widget>[
                      Row(
                        children: <Widget>[
                          StatusPill(
                            label: _liveProposals[i].action == 'retire' ? s.tr('归档', 'Retire') : s.tr('新增', 'Add'),
                            tone: _liveProposals[i].action == 'retire' ? StatusTone.pendingDecision : StatusTone.todo,
                          ),
                          if (_liveProposals[i].reason != null && _liveProposals[i].reason!.isNotEmpty) ...<Widget>[
                            const SizedBox(width: 8),
                            Expanded(
                              child: Text(
                                _liveProposals[i].reason!,
                                style: theme.typography.caption.copyWith(color: theme.palette.muted),
                                maxLines: 1,
                                overflow: TextOverflow.ellipsis,
                              ),
                            ),
                          ],
                        ],
                      ),
                      const SizedBox(height: 6),
                      Text(_liveProposals[i].fact, style: theme.typography.body),
                      const SizedBox(height: 8),
                      Row(
                        children: <Widget>[
                          ChipPill(
                            key: ValueKey<String>('dream-accept-$i'),
                            label: s.tr('采纳', 'Accept'),
                            selected: true,
                            onTap: _busyAction ? () {} : () => _acceptLiveProposal(i),
                          ),
                          const SizedBox(width: 8),
                          ChipPill(
                            key: ValueKey<String>('dream-reject-$i'),
                            label: s.tr('忽略', 'Reject'),
                            selected: false,
                            onTap: _busyAction ? () {} : () => _rejectLiveProposal(i),
                          ),
                        ],
                      ),
                    ],
                  ),
                ),
              if (_liveProposals.isNotEmpty)
                GroupedRow(
                  key: const ValueKey<String>('dream-abandon'),
                  title: s.tr('放弃整场梦并回退快照', 'Abandon Dream & Restore Snapshot'),
                  destructive: true,
                  onTap: _busyAction ? null : _abandonLiveDream,
                ),
            ] else ...<Widget>[
              for (var i = 0; i < _previewProposals.length; i++)
                Padding(
                  key: ValueKey<String>('dream-proposal-$i'),
                  padding: const EdgeInsets.fromLTRB(14, 10, 14, 10),
                  child: Column(
                    crossAxisAlignment: CrossAxisAlignment.start,
                    children: <Widget>[
                      Text(_previewProposals[i].resolve(s.locale), style: theme.typography.body),
                      const SizedBox(height: 8),
                      Row(
                        children: <Widget>[
                          ChipPill(
                            key: ValueKey<String>('dream-accept-$i'),
                            label: s.tr('采纳', 'Accept'),
                            selected: true,
                            onTap: () => setState(() => _previewProposals.removeAt(i)),
                          ),
                          const SizedBox(width: 8),
                          ChipPill(
                            key: ValueKey<String>('dream-reject-$i'),
                            label: s.tr('忽略', 'Reject'),
                            selected: false,
                            onTap: () => setState(() => _previewProposals.removeAt(i)),
                          ),
                        ],
                      ),
                    ],
                  ),
                ),
              if (_previewProposals.isNotEmpty)
                GroupedRow(
                  key: const ValueKey<String>('dream-abandon'),
                  title: s.tr('放弃整场梦并回退快照', 'Abandon Dream & Restore Snapshot'),
                  destructive: true,
                  onTap: () => setState(() => _previewProposals.clear()),
                ),
            ],
          ],
        ),
        if (isLive && _recentDreams.isNotEmpty)
          GroupedSection(
            header: s.tr('最近梦境记录（${_recentDreams.length}）', 'RECENT DREAMS (${_recentDreams.length})'),
            children: <Widget>[
              for (final d in _recentDreams.take(3))
                GroupedRow(
                  title: (d.summary != null && d.summary!.isNotEmpty)
                      ? d.summary!
                      : s.tr('记忆整理 · ${d.operationCount} 项变更', 'Memory curation · ${d.operationCount} ops'),
                  subtitle: '${d.startedAt.resolve(s.locale)} · ${d.review ?? d.status}',
                ),
            ],
          ),
        GroupedSection(
          header: s.tr('已存储记忆（${items.length}）', 'STORED MEMORIES (${items.length})'),
          children: <Widget>[
            if (_loading && items.isEmpty)
              GroupedRow(title: s.tr('正在从服务端同步记忆…', 'Loading memories from server…'))
            else if (items.isEmpty)
              GroupedRow(title: s.tr('当前筛选下暂无记忆', 'No memories match filter'))
            else
              for (final m in items)
                GroupedRow(
                  key: ValueKey<String>('memory-${m.id}'),
                  title: m.text.resolve(s.locale),
                  subtitle: _kindLabel(m.kind, s),
                  trailing: GlassPressable(
                    semanticLabel: s.tr('删除记忆', 'Delete memory'),
                    onPressed: () => _deleteMemory(m),
                    builder: (context, _) => Icon(BotSeatIcons.trash, size: 17, color: theme.palette.danger),
                  ),
                ),
          ],
        ),
      ],
    );
  }
}

/// `/bot/:id/library` — Bot-scoped library files list opening document/media viewer.
class BotLibraryScreen extends StatelessWidget {
  const BotLibraryScreen({super.key, required this.botId});

  final String botId;

  @override
  Widget build(BuildContext context) {
    final controller = AppScope.of(context);
    final s = S.of(context);
    final bot = controller.botById(botId) ?? controller.bots.firstOrNull;
    final targetBotId = bot?.id ?? botId;
    final botName = bot?.name.resolve(s.locale) ?? s.tr('机器人', 'Bot');
    final entries = controller.libraryFor(targetBotId);

    return ShellPage(
      title: s.tr('$botName · 资料库', '$botName · Library'),
      children: <Widget>[
        GroupedSection(
          header: s.tr('关联文档与媒体（${entries.length}）', 'DOCUMENTS & MEDIA (${entries.length})'),
          children: <Widget>[
            if (entries.isEmpty)
              GroupedRow(title: s.tr('暂无关联资料', 'No library entries yet'))
            else
              for (final e in entries)
                GroupedRow(
                  title: e.title.resolve(s.locale),
                  subtitle: e.meta.resolve(s.locale),
                  icon: BotSeatIcons.doc,
                  showChevron: true,
                  onTap: () => unawaited(openLibraryEntry(context, e, fallbackBotId: targetBotId)),
                ),
          ],
        ),
      ],
    );
  }
}
