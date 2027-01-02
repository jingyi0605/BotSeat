import 'dart:async';

import 'package:botseat_mobile/design_system/design_system.dart';
import 'package:botseat_mobile/features/conversation/conversation_layout_store.dart';
import 'package:botseat_mobile/features/directory/directory_screen.dart' show ActiveTasksSheet, TypingDots;
import 'package:botseat_mobile/features/settings/shell_kit.dart';
import 'package:botseat_mobile/l10n/app_strings.dart';
import 'package:botseat_mobile/router/app_routes.dart';
import 'package:botseat_mobile/state/app_state.dart';
import 'package:flutter/widgets.dart';

import 'tablet_popover_menu.dart';
import 'tablet_shell_controller.dart';

enum _SidebarRowAction { pinToggle, muteToggle, inspect, hide, delete }

/// Desktop-style collapsible left sidebar for iPad / wide tablets.
///
/// Mirrors `apps/desktop/src/app/WorkspaceShell.tsx`:
/// - Top utility bar (collapse toggle, search, outcomes with badge, create)
/// - Scrollable pinned bot grid + collapsible conversation sections
/// - Bottom account/space capsule, active tasks indicator, and plugins button
///
/// Uses lightweight static/translucent surfaces (0 live blur slots) so the
/// multi-pane shell stays strictly within `GlassBudgetScope`.
class TabletSidebarPane extends StatefulWidget {
  const TabletSidebarPane({
    super.key,
    required this.shell,
    required this.width,
    this.isFloatingOverlay = false,
    this.onAfterNavigate,
  });

  final TabletShellController shell;
  final double width;
  final bool isFloatingOverlay;
  final VoidCallback? onAfterNavigate;

  @override
  State<TabletSidebarPane> createState() => _TabletSidebarPaneState();
}

class _TabletSidebarPaneState extends State<TabletSidebarPane> {
  final Set<String> _collapsedSectionIds = <String>{};

  void _selectConversation(AppController controller, ConversationSummary c) {
    controller.markConversationRead(c.id);
    widget.shell.selectConversation(c.id);
    widget.onAfterNavigate?.call();
  }

  void _selectBot(AppController controller, BotProfile bot) {
    final conv = controller.conversationForBot(bot.id);
    if (conv != null) {
      _selectConversation(controller, conv);
    } else {
      widget.shell.pushInspectorSubRoute(
        InspectorSubRoute(kind: InspectorSubRouteKind.memberBotDetails, botId: bot.id),
      );
      widget.onAfterNavigate?.call();
    }
  }

  Future<void> _showContextMenu(
    BuildContext context,
    AppController controller,
    ConversationLayoutStore store,
    ConversationSummary c,
    Offset anchor,
  ) async {
    final s = S.of(context);
    final bot = c.isGroup || c.botIds.isEmpty ? null : controller.botById(c.botIds.first);
    final action = await showAnchoredGlassMenu<_SidebarRowAction>(
      context: context,
      anchor: anchor,
      items: <AnchoredMenuItem<_SidebarRowAction>>[
        if (bot != null)
          AnchoredMenuItem<_SidebarRowAction>(
            value: _SidebarRowAction.pinToggle,
            icon: BotSeatIcons.pin,
            label: bot.pinned ? s.tr('取消置顶', 'Unpin') : s.tr('置顶', 'Pin'),
          ),
        AnchoredMenuItem<_SidebarRowAction>(
          value: _SidebarRowAction.muteToggle,
          icon: c.muted ? BotSeatIcons.bell : BotSeatIcons.bellOff,
          label: c.muted ? s.tr('取消免打扰', 'Unmute') : s.tr('消息免打扰', 'Mute'),
        ),
        AnchoredMenuItem<_SidebarRowAction>(
          value: _SidebarRowAction.inspect,
          icon: BotSeatIcons.info,
          label: c.isGroup ? s.tr('群聊资料', 'Group profile') : s.tr('机器人信息', 'Bot info'),
        ),
        AnchoredMenuItem<_SidebarRowAction>(
          value: _SidebarRowAction.hide,
          icon: BotSeatIcons.eyeOff,
          label: s.tr('在侧栏隐藏', 'Hide from sidebar'),
        ),
        AnchoredMenuItem<_SidebarRowAction>(
          value: _SidebarRowAction.delete,
          icon: BotSeatIcons.trash,
          label: c.isGroup ? s.tr('删除群聊', 'Delete group') : s.tr('删除会话', 'Delete conversation'),
          destructive: true,
        ),
      ],
    );
    if (!mounted || action == null) return;
    switch (action) {
      case _SidebarRowAction.pinToggle:
        if (bot != null) controller.toggleBotPin(bot.id);
      case _SidebarRowAction.muteToggle:
        controller.toggleConversationMute(c.id);
      case _SidebarRowAction.inspect:
        controller.markConversationRead(c.id);
        widget.shell.selectConversation(c.id);
        widget.shell.setInspectorOpen(true);
      case _SidebarRowAction.hide:
        store.setHidden(c.id, true);
      case _SidebarRowAction.delete:
        ConversationMutations.remove(controller, c.id);
    }
  }

  bool _isPinnedConversation(
    ConversationSummary c,
    Set<String> pinnedBotIds,
    Set<String> pinnedChannelIds,
  ) {
    if (c.isGroup) return false;
    if (pinnedChannelIds.contains(c.id)) return true;
    return c.botIds.isNotEmpty && pinnedBotIds.contains(c.botIds.first);
  }

  @override
  Widget build(BuildContext context) {
    return ConversationLayoutBuilder(
      builder: (context, controller, store) {
        final s = S.of(context);
        final theme = BotSeatTheme.of(context);
        final p = theme.palette;
        // Use viewPadding (keyboard-independent) so opening iPad software keyboard
        // inside the main chat canvas never jitters or reflows the left sidebar.
        final safe = MediaQuery.viewPaddingOf(context);
        final selectedConvId = widget.shell.activeSection == TabletWorkspaceSection.chat
            ? widget.shell.resolvedConversationId(controller)
            : null;
        final pinned = controller.pinnedBots;
        final working = controller.bots.where((b) => b.working).toList(growable: false);
        final frameBg = p.isDark ? const Color(0xFF0E0E10) : p.settingsBackground;

        return GestureDetector(
          behavior: HitTestBehavior.translucent,
          onHorizontalDragEnd: (details) {
            if ((details.primaryVelocity ?? 0) < -360) {
              playHaptic(HapticEffect.selection);
              widget.shell.setSidebarOpen(false);
            }
          },
          child: Container(
            key: const ValueKey<String>('tablet-sidebar-pane'),
            width: widget.width,
            decoration: BoxDecoration(
              color: frameBg,
              border: widget.isFloatingOverlay
                  ? Border(right: BorderSide(color: p.hairline, width: 0.75))
                  : null,
              boxShadow: widget.isFloatingOverlay
                  ? const <BoxShadow>[
                      BoxShadow(color: Color(0x28000000), blurRadius: 24, offset: Offset(4, 0)),
                    ]
                  : null,
            ),
            child: Column(
              children: <Widget>[
                // Top utility bar (mirrors WorkspaceShell.tsx sidebar header)
                Padding(
                  padding: EdgeInsets.fromLTRB(8, safe.top + 6, 8, 4),
                  child: SizedBox(
                    height: 44,
                    child: Row(
                      children: <Widget>[
                        PaneHeaderIconButton(
                          key: const ValueKey<String>('tablet-sidebar-collapse'),
                          icon: BotSeatIcons.sidebar,
                          semanticLabel: s.tr('收起侧边栏', 'Collapse sidebar'),
                          onPressed: widget.shell.toggleSidebar,
                        ),
                        const Spacer(),
                        PaneHeaderIconButton(
                          key: const ValueKey<String>('tablet-sidebar-search'),
                          icon: BotSeatIcons.search,
                          semanticLabel: s.search,
                          onPressed: () {
                            Navigator.of(context).pushNamed(AppRoutes.messageSearch);
                            widget.onAfterNavigate?.call();
                          },
                        ),
                        Stack(
                          clipBehavior: Clip.none,
                          children: <Widget>[
                            PaneHeaderIconButton(
                              key: const ValueKey<String>('tablet-sidebar-outcomes'),
                              icon: BotSeatIcons.target,
                              active: widget.shell.activeSection == TabletWorkspaceSection.outcomes,
                              semanticLabel: s.outcomes,
                              onPressed: () {
                                widget.shell.openOutcomes();
                                widget.onAfterNavigate?.call();
                              },
                            ),
                            if (controller.needsMeCount > 0)
                              Positioned(
                                top: 5,
                                right: 4,
                                child: IgnorePointer(
                                  child: CountBadge(count: controller.needsMeCount),
                                ),
                              ),
                          ],
                        ),
                        PaneHeaderIconButton(
                          key: const ValueKey<String>('tablet-sidebar-new'),
                          icon: BotSeatIcons.plus,
                          semanticLabel: s.newConversation,
                          onPressed: () {
                            Navigator.of(context).pushNamed(AppRoutes.conversationCreate);
                            widget.onAfterNavigate?.call();
                          },
                        ),
                      ],
                    ),
                  ),
                ),
                if (controller.enterpriseFailClosed)
                  Padding(
                    padding: const EdgeInsets.fromLTRB(10, 0, 10, 6),
                    child: ShellNotice(
                      key: const ValueKey<String>('tablet-sidebar-fail-closed'),
                      tone: NoticeTone.danger,
                      message: s.enterpriseDisconnected,
                    ),
                  ),
                // Unified scrollable roster
                Expanded(
                  child: ListView(
                    key: const ValueKey<String>('tablet-sidebar-list'),
                    padding: const EdgeInsets.fromLTRB(8, 4, 8, 12),
                    children: <Widget>[
                      if (pinned.isNotEmpty)
                        _TabletPinnedGrid(
                          bots: pinned,
                          controller: controller,
                          selectedConversationId: selectedConvId,
                          onSelectBot: (b) => _selectBot(controller, b),
                          onContextMenu: (b, anchor) {
                            final conv = controller.conversationForBot(b.id);
                            if (conv != null) {
                              unawaited(_showContextMenu(context, controller, store, conv, anchor));
                            }
                          },
                        ),
                      if (controller.hasServerSidebarLayout)
                        ..._buildServerSections(context, controller, store, selectedConvId)
                      else
                        for (final section in ConversationSection.values)
                          ..._buildDefaultSection(context, controller, store, section, selectedConvId),
                      if (controller.conversations.isEmpty)
                        Padding(
                          padding: const EdgeInsets.symmetric(horizontal: 16, vertical: 36),
                          child: Column(
                            children: <Widget>[
                              Icon(BotSeatIcons.message, size: 28, color: p.faint),
                              const SizedBox(height: 8),
                              Text(
                                s.tr('还没有会话', 'No conversations yet'),
                                style: theme.typography.secondary,
                                textAlign: TextAlign.center,
                              ),
                            ],
                          ),
                        ),
                    ],
                  ),
                ),
                // Bottom footer bar (Account/Space + Working indicator + Plugins)
                Container(
                  padding: EdgeInsets.fromLTRB(8, 6, 8, safe.bottom + 8),
                  decoration: BoxDecoration(
                    border: Border(top: BorderSide(color: p.hairline, width: 0.75)),
                  ),
                  child: Row(
                    children: <Widget>[
                      Expanded(
                        child: _SidebarAccountTile(
                          key: const ValueKey<String>('tablet-sidebar-settings'),
                          controller: controller,
                          active: widget.shell.activeSection == TabletWorkspaceSection.settings,
                          onTap: () {
                            widget.shell.openSettings();
                            widget.onAfterNavigate?.call();
                          },
                        ),
                      ),
                      if (working.isNotEmpty)
                        Padding(
                          padding: const EdgeInsets.only(left: 4),
                          child: PaneHeaderIconButton(
                            key: const ValueKey<String>('tablet-sidebar-activity'),
                            icon: BotSeatIcons.bolt,
                            semanticLabel: s.workingCount(working.length),
                            onPressed: () {
                              unawaited(showLiquidGlassSheet<void>(
                                context: context,
                                detents: const <double>[0.52, 0.84],
                                builder: (_) => ActiveTasksSheet(controller: controller),
                              ));
                            },
                          ),
                        ),
                      PaneHeaderIconButton(
                        key: const ValueKey<String>('tablet-sidebar-plugins'),
                        icon: BotSeatIcons.gridPlus,
                        active: widget.shell.activeSection == TabletWorkspaceSection.plugins,
                        semanticLabel: s.plugins,
                        onPressed: () {
                          widget.shell.openPlugins();
                          widget.onAfterNavigate?.call();
                        },
                      ),
                    ],
                  ),
                ),
              ],
            ),
          ),
        );
      },
    );
  }

  List<Widget> _buildServerSections(
    BuildContext context,
    AppController controller,
    ConversationLayoutStore store,
    String? selectedConvId,
  ) {
    final s = S.of(context);
    final pinned = controller.pinnedBots;
    final pinnedBotIds = pinned.map((b) => b.id).toSet();
    final pinnedChannelIds = pinned.map((b) => b.dmChannelId).whereType<String>().toSet();
    final visible = controller.conversations
        .where((c) =>
            !c.hiddenFromSidebar && !store.isHidden(c.id) && !_isPinnedConversation(c, pinnedBotIds, pinnedChannelIds))
        .toList(growable: false);
    if (visible.isEmpty) return const <Widget>[];

    final out = <Widget>[];
    final assigned = <String>{};
    for (final sec in controller.sidebarSections) {
      final items = visible.where((c) => c.sectionId == sec.id).toList(growable: false);
      if (items.isEmpty) continue;
      for (final item in items) {
        assigned.add(item.id);
      }
      final collapsed = _collapsedSectionIds.contains(sec.id);
      out.add(_SidebarSectionHeader(
        title: sec.name,
        count: items.length,
        collapsed: collapsed,
        onTap: () => setState(() => collapsed ? _collapsedSectionIds.remove(sec.id) : _collapsedSectionIds.add(sec.id)),
      ));
      if (!collapsed) {
        for (final c in items) {
          out.add(_TabletSidebarRow(
            key: ValueKey<String>('tablet-conv-row-${c.id}'),
            conversation: c,
            controller: controller,
            selected: c.id == selectedConvId,
            onTap: () => _selectConversation(controller, c),
            onContextMenu: (anchor) => unawaited(_showContextMenu(context, controller, store, c, anchor)),
          ));
        }
      }
    }

    final ungrouped = visible.where((c) => !assigned.contains(c.id)).toList(growable: false);
    if (ungrouped.isNotEmpty) {
      const keyId = '__ungrouped__';
      final collapsed = _collapsedSectionIds.contains(keyId);
      final title = controller.sidebarSections.isEmpty ? s.tr('全部会话', 'Conversations') : s.tr('未分组', 'Other');
      out.add(_SidebarSectionHeader(
        title: title,
        count: ungrouped.length,
        collapsed: collapsed,
        onTap: () => setState(() => collapsed ? _collapsedSectionIds.remove(keyId) : _collapsedSectionIds.add(keyId)),
      ));
      if (!collapsed) {
        for (final c in ungrouped) {
          out.add(_TabletSidebarRow(
            key: ValueKey<String>('tablet-conv-row-${c.id}'),
            conversation: c,
            controller: controller,
            selected: c.id == selectedConvId,
            onTap: () => _selectConversation(controller, c),
            onContextMenu: (anchor) => unawaited(_showContextMenu(context, controller, store, c, anchor)),
          ));
        }
      }
    }
    return out;
  }

  List<Widget> _buildDefaultSection(
    BuildContext context,
    AppController controller,
    ConversationLayoutStore store,
    ConversationSection section,
    String? selectedConvId,
  ) {
    final s = S.of(context);
    final pinned = controller.pinnedBots;
    final pinnedBotIds = pinned.map((b) => b.id).toSet();
    final pinnedChannelIds = pinned.map((b) => b.dmChannelId).whereType<String>().toSet();
    final items = store
        .visibleIn(controller, section)
        .where((c) => !c.hiddenFromSidebar && !_isPinnedConversation(c, pinnedBotIds, pinnedChannelIds))
        .toList(growable: false);
    if (items.isEmpty) return const <Widget>[];
    final keyId = section.name;
    final collapsed = _collapsedSectionIds.contains(keyId);
    return <Widget>[
      _SidebarSectionHeader(
        title: section == ConversationSection.work ? s.work : s.life,
        count: items.length,
        collapsed: collapsed,
        onTap: () => setState(() => collapsed ? _collapsedSectionIds.remove(keyId) : _collapsedSectionIds.add(keyId)),
      ),
      if (!collapsed)
        for (final c in items)
          _TabletSidebarRow(
            key: ValueKey<String>('tablet-conv-row-${c.id}'),
            conversation: c,
            controller: controller,
            selected: c.id == selectedConvId,
            onTap: () => _selectConversation(controller, c),
            onContextMenu: (anchor) => unawaited(_showContextMenu(context, controller, store, c, anchor)),
          ),
    ];
  }
}

class _SidebarSectionHeader extends StatelessWidget {
  const _SidebarSectionHeader({
    required this.title,
    required this.count,
    required this.collapsed,
    required this.onTap,
  });

  final String title;
  final int count;
  final bool collapsed;
  final VoidCallback onTap;

  @override
  Widget build(BuildContext context) {
    final theme = BotSeatTheme.of(context);
    final p = theme.palette;
    return GestureDetector(
      behavior: HitTestBehavior.opaque,
      onTap: () {
        playHaptic(HapticEffect.selection);
        onTap();
      },
      child: Container(
        constraints: const BoxConstraints(minHeight: 44),
        padding: const EdgeInsets.fromLTRB(8, 10, 8, 6),
        alignment: Alignment.centerLeft,
        child: Row(
          children: <Widget>[
            Text(
              title,
              style: theme.typography.caption.copyWith(
                fontSize: 12,
                fontWeight: uiWeight(FontWeight.w600),
                color: p.muted,
              ),
            ),
            const SizedBox(width: 4),
            AnimatedRotation(
              turns: collapsed ? -0.25 : 0,
              duration: const Duration(milliseconds: 160),
              child: Icon(BotSeatIcons.chevronDown, size: 12, color: p.muted),
            ),
            const Spacer(),
            Text('$count', style: theme.typography.caption.copyWith(fontSize: 11, color: p.faint)),
          ],
        ),
      ),
    );
  }
}

class _TabletPinnedGrid extends StatelessWidget {
  const _TabletPinnedGrid({
    required this.bots,
    required this.controller,
    required this.selectedConversationId,
    required this.onSelectBot,
    required this.onContextMenu,
  });

  final List<BotProfile> bots;
  final AppController controller;
  final String? selectedConversationId;
  final ValueChanged<BotProfile> onSelectBot;
  final void Function(BotProfile bot, Offset anchor) onContextMenu;

  @override
  Widget build(BuildContext context) {
    return Padding(
      padding: const EdgeInsets.fromLTRB(2, 2, 2, 8),
      child: Wrap(
        spacing: 6,
        runSpacing: 8,
        children: <Widget>[
          for (final bot in bots)
            _TabletPinnedTile(
              bot: bot,
              controller: controller,
              selected: selectedConversationId != null &&
                  controller.conversationForBot(bot.id)?.id == selectedConversationId,
              onTap: () => onSelectBot(bot),
              onContextMenu: (anchor) => onContextMenu(bot, anchor),
            ),
        ],
      ),
    );
  }
}

class _TabletPinnedTile extends StatefulWidget {
  const _TabletPinnedTile({
    required this.bot,
    required this.controller,
    required this.selected,
    required this.onTap,
    required this.onContextMenu,
  });

  final BotProfile bot;
  final AppController controller;
  final bool selected;
  final VoidCallback onTap;
  final ValueChanged<Offset> onContextMenu;

  @override
  State<_TabletPinnedTile> createState() => _TabletPinnedTileState();
}

class _TabletPinnedTileState extends State<_TabletPinnedTile> {
  bool _hovered = false;

  @override
  Widget build(BuildContext context) {
    final theme = BotSeatTheme.of(context);
    final p = theme.palette;
    final s = S.of(context);
    final unread = widget.controller.conversationForBot(widget.bot.id)?.unread ?? 0;
    final bg = widget.selected
        ? p.text.withValues(alpha: p.isDark ? 0.12 : 0.08)
        : _hovered
            ? p.text.withValues(alpha: p.isDark ? 0.07 : 0.04)
            : const Color(0x00000000);

    return SizedBox(
      width: 76,
      child: MouseRegion(
        cursor: SystemMouseCursors.click,
        onEnter: (_) => setState(() => _hovered = true),
        onExit: (_) => setState(() => _hovered = false),
        child: GestureDetector(
          key: ValueKey<String>('tablet-pinned-${widget.bot.id}'),
          behavior: HitTestBehavior.opaque,
          onTap: () {
            playHaptic(HapticEffect.lightTap);
            widget.onTap();
          },
          onLongPressStart: (details) {
            playHaptic(HapticEffect.heavyImpact);
            widget.onContextMenu(details.globalPosition);
          },
          onSecondaryTapDown: (details) => widget.onContextMenu(details.globalPosition),
          child: Container(
            padding: const EdgeInsets.symmetric(horizontal: 4, vertical: 6),
            decoration: BoxDecoration(
              color: bg,
              borderRadius: BorderRadius.circular(12),
            ),
            child: Column(
              mainAxisSize: MainAxisSize.min,
              children: <Widget>[
                SizedBox(
                  width: 56,
                  height: 54,
                  child: Stack(
                    clipBehavior: Clip.none,
                    alignment: Alignment.center,
                    children: <Widget>[
                      BotAvatar(
                        spec: widget.bot.avatar,
                        size: 48,
                        active: widget.bot.working,
                        semanticLabel: s.text(widget.bot.name),
                        imageBytes: widget.controller.avatarBytesFor(widget.bot.avatarUrl),
                      ),
                      if (unread > 0)
                        Positioned(
                          top: 0,
                          right: 0,
                          child: CountBadge(count: unread),
                        ),
                    ],
                  ),
                ),
                const SizedBox(height: 4),
                Text(
                  s.text(widget.bot.name),
                  maxLines: 1,
                  overflow: TextOverflow.ellipsis,
                  textAlign: TextAlign.center,
                  style: theme.typography.caption.copyWith(
                    fontSize: 11.5,
                    fontWeight: widget.selected ? uiWeight(FontWeight.w600) : FontWeight.w500,
                    color: widget.selected ? p.text : p.text2,
                  ),
                ),
              ],
            ),
          ),
        ),
      ),
    );
  }
}

class _TabletSidebarRow extends StatefulWidget {
  const _TabletSidebarRow({
    super.key,
    required this.conversation,
    required this.controller,
    required this.selected,
    required this.onTap,
    required this.onContextMenu,
  });

  final ConversationSummary conversation;
  final AppController controller;
  final bool selected;
  final VoidCallback onTap;
  final ValueChanged<Offset> onContextMenu;

  @override
  State<_TabletSidebarRow> createState() => _TabletSidebarRowState();
}

class _TabletSidebarRowState extends State<_TabletSidebarRow> {
  bool _hovered = false;
  bool _pressed = false;

  @override
  Widget build(BuildContext context) {
    final theme = BotSeatTheme.of(context);
    final p = theme.palette;
    final t = theme.typography;
    final s = S.of(context);
    final c = widget.conversation;
    final firstBot = c.botIds.isEmpty ? null : widget.controller.botById(c.botIds.first);
    final working = !c.isGroup && (firstBot?.working ?? false);
    final bg = widget.selected
        ? (p.isDark ? p.text.withValues(alpha: 0.13) : p.card)
        : _pressed
            ? p.text.withValues(alpha: p.isDark ? 0.10 : 0.06)
            : _hovered
                ? p.text.withValues(alpha: p.isDark ? 0.06 : 0.04)
                : const Color(0x00000000);

    final bots = <BotProfile>[
      for (final id in c.botIds)
        if (widget.controller.botById(id) != null) widget.controller.botById(id)!,
    ];
    final convBytes = widget.controller.avatarBytesFor(c.avatarUrl);
    final Widget avatar;
    if (convBytes != null && convBytes.isNotEmpty) {
      avatar = BotAvatar(
        spec: const BotAvatarSpec(BotAvatarColor.slate, BotAvatarShape.round),
        size: 38,
        showStateDot: working,
        imageBytes: convBytes,
      );
    } else if (c.isGroup && bots.isNotEmpty) {
      avatar = StackedGroupAvatar(members: bots.map((b) => b.avatar).toList(), size: 38);
    } else if (bots.isNotEmpty) {
      avatar = BotAvatar(
        spec: bots.first.avatar,
        size: 38,
        showStateDot: working,
        imageBytes: widget.controller.avatarBytesFor(bots.first.avatarUrl),
      );
    } else {
      avatar = const SizedBox.square(dimension: 38);
    }

    return Padding(
      padding: const EdgeInsets.symmetric(vertical: 1.5),
      child: Semantics(
        button: true,
        selected: widget.selected,
        label: s.text(c.title),
        child: MouseRegion(
          cursor: SystemMouseCursors.click,
          onEnter: (_) => setState(() => _hovered = true),
          onExit: (_) => setState(() => _hovered = false),
          child: GestureDetector(
            behavior: HitTestBehavior.opaque,
            onTapDown: (_) => setState(() => _pressed = true),
            onTapCancel: () => setState(() => _pressed = false),
            onTapUp: (_) => setState(() => _pressed = false),
            onTap: () {
              playHaptic(HapticEffect.lightTap);
              widget.onTap();
            },
            onLongPressStart: (details) {
              setState(() => _pressed = false);
              playHaptic(HapticEffect.heavyImpact);
              widget.onContextMenu(details.globalPosition);
            },
            onSecondaryTapDown: (details) => widget.onContextMenu(details.globalPosition),
            child: Container(
              constraints: const BoxConstraints(minHeight: 54),
              padding: const EdgeInsets.symmetric(horizontal: 10, vertical: 8),
              decoration: BoxDecoration(
                color: bg,
                borderRadius: BorderRadius.circular(11),
                border: widget.selected && !p.isDark
                    ? Border.all(color: p.hairline, width: 0.75)
                    : null,
              ),
              child: Row(
                children: <Widget>[
                  avatar,
                  const SizedBox(width: 10),
                  Expanded(
                    child: Column(
                      crossAxisAlignment: CrossAxisAlignment.start,
                      mainAxisSize: MainAxisSize.min,
                      children: <Widget>[
                        Row(
                          children: <Widget>[
                            Expanded(
                              child: Text(
                                s.text(c.title),
                                maxLines: 1,
                                overflow: TextOverflow.ellipsis,
                                style: t.rowTitle.copyWith(
                                  fontSize: 13.5,
                                  fontWeight: widget.selected ? uiWeight(FontWeight.w600) : FontWeight.w500,
                                ),
                              ),
                            ),
                            const SizedBox(width: 6),
                            Text(
                              s.text(c.timeLabel),
                              style: t.caption.copyWith(fontSize: 11, color: p.faint),
                            ),
                          ],
                        ),
                        const SizedBox(height: 2),
                        Row(
                          children: <Widget>[
                            if (c.typing) ...<Widget>[const TypingDots(), const SizedBox(width: 5)],
                            Expanded(
                              child: Text(
                                s.text(c.lastMessage),
                                maxLines: 1,
                                overflow: TextOverflow.ellipsis,
                                style: t.secondary.copyWith(
                                  fontSize: 12,
                                  color: c.typing ? p.text2 : p.muted,
                                ),
                              ),
                            ),
                            if (c.unread > 0) ...<Widget>[const SizedBox(width: 6), CountBadge(count: c.unread)],
                            if (c.muted) ...<Widget>[
                              const SizedBox(width: 4),
                              Icon(BotSeatIcons.bellOff, size: 12, color: p.faint),
                            ],
                          ],
                        ),
                      ],
                    ),
                  ),
                ],
              ),
            ),
          ),
        ),
      ),
    );
  }
}

class _SidebarAccountTile extends StatefulWidget {
  const _SidebarAccountTile({
    super.key,
    required this.controller,
    required this.active,
    required this.onTap,
  });

  final AppController controller;
  final bool active;
  final VoidCallback onTap;

  @override
  State<_SidebarAccountTile> createState() => _SidebarAccountTileState();
}

class _SidebarAccountTileState extends State<_SidebarAccountTile> {
  bool _hovered = false;

  @override
  Widget build(BuildContext context) {
    final theme = BotSeatTheme.of(context);
    final p = theme.palette;
    final s = S.of(context);
    final user = widget.controller.user;
    final displayName = (user?.displayName.trim().isNotEmpty ?? false)
        ? user!.displayName
        : (user?.username ?? s.settings);
    final spaceLabel = widget.controller.isEnterprise
        ? (widget.controller.enterpriseName ?? s.enterpriseSpace)
        : (widget.controller.personalSpaceName.isNotEmpty
            ? widget.controller.personalSpaceName
            : s.personalSpace);
    final hasUpdate = widget.controller.updateIndicator.hasAnyUpdate;
    final bg = widget.active
        ? p.text.withValues(alpha: p.isDark ? 0.12 : 0.08)
        : _hovered
            ? p.text.withValues(alpha: p.isDark ? 0.07 : 0.04)
            : const Color(0x00000000);

    return Semantics(
      button: true,
      label: s.settings,
      child: MouseRegion(
        cursor: SystemMouseCursors.click,
        onEnter: (_) => setState(() => _hovered = true),
        onExit: (_) => setState(() => _hovered = false),
        child: GestureDetector(
          behavior: HitTestBehavior.opaque,
          onTap: () {
            playHaptic(HapticEffect.lightTap);
            widget.onTap();
          },
          child: Container(
            height: 44,
            padding: const EdgeInsets.symmetric(horizontal: 6),
            decoration: BoxDecoration(
              color: bg,
              borderRadius: BorderRadius.circular(10),
            ),
            child: Row(
              children: <Widget>[
                Stack(
                  clipBehavior: Clip.none,
                  children: <Widget>[
                    UserAvatarCircle(
                      initial: displayName.isNotEmpty ? displayName.substring(0, 1).toUpperCase() : 'B',
                      size: 30,
                      fontSize: 13,
                      imageBytes: widget.controller.avatarBytesFor(user?.avatarUrl),
                    ),
                    if (hasUpdate)
                      Positioned(
                        top: -1,
                        right: -1,
                        child: Container(
                          width: 8,
                          height: 8,
                          decoration: BoxDecoration(
                            color: p.link,
                            shape: BoxShape.circle,
                            border: Border.all(color: p.settingsBackground, width: 1.5),
                          ),
                        ),
                      ),
                  ],
                ),
                const SizedBox(width: 8),
                Expanded(
                  child: Column(
                    mainAxisAlignment: MainAxisAlignment.center,
                    crossAxisAlignment: CrossAxisAlignment.start,
                    children: <Widget>[
                      Text(
                        displayName,
                        maxLines: 1,
                        overflow: TextOverflow.ellipsis,
                        style: theme.typography.rowTitle.copyWith(fontSize: 13),
                      ),
                      Text(
                        spaceLabel,
                        maxLines: 1,
                        overflow: TextOverflow.ellipsis,
                        style: theme.typography.caption.copyWith(fontSize: 11, color: p.muted),
                      ),
                    ],
                  ),
                ),
              ],
            ),
          ),
        ),
      ),
    );
  }
}
