import 'package:botseat_mobile/design_system/design_system.dart';
import 'package:botseat_mobile/l10n/app_strings.dart';
import 'package:botseat_mobile/router/app_routes.dart';
import 'package:botseat_mobile/state/app_state.dart';
import 'package:flutter/widgets.dart';

import '../settings/shell_kit.dart';

/// `/bot/:id/details` — Bot overview (`06-bot-details.html`, `tasks.md` 3.5):
/// Hero plastic robot avatar over soft glow, 4 quick actions (Chat / Call /
/// Computer / Duplicate), active tasks progress, memory summary (128 items),
/// library thumbnails, and routines toggle list.
class BotDetailsScreen extends StatefulWidget {
  const BotDetailsScreen({super.key, required this.botId});

  final String botId;

  @override
  State<BotDetailsScreen> createState() => _BotDetailsScreenState();
}

class _BotDetailsScreenState extends State<BotDetailsScreen> {
  String? _toast;

  void _showToast(String msg) {
    setState(() => _toast = msg);
    Future<void>.delayed(const Duration(seconds: 2), () {
      if (mounted && _toast == msg) setState(() => _toast = null);
    });
  }

  @override
  Widget build(BuildContext context) {
    final controller = AppScope.of(context);
    final s = S.of(context);
    final theme = BotSeatTheme.of(context);
    final p = theme.palette;
    final bot = controller.botById(widget.botId) ?? controller.bots.first;
    final conv = controller.conversationForBot(bot.id);
    final tasks = controller.tasksFor(bot.id);
    final memories = controller.memoriesFor(bot.id);
    final routines = controller.routinesFor(bot.id);
    final lib = controller.libraryFor(bot.id);

    return ShellPage(
      title: bot.name.resolve(s.locale),
      trailing: <Widget>[
        GlassCapsuleGroup(
          children: <Widget>[
            GlassIconCapsuleButton(
              key: const ValueKey<String>('bot-details-memory-btn'),
              icon: BotSeatIcons.brain,
              semanticLabel: s.tr('记忆', 'Memory'),
              embedded: true,
              onPressed: () => Navigator.of(context).pushNamed(AppRoutes.botMemoryPath(bot.id)),
            ),
            GlassIconCapsuleButton(
              key: const ValueKey<String>('bot-details-settings-btn'),
              icon: BotSeatIcons.gear,
              semanticLabel: s.tr('设置', 'Settings'),
              embedded: true,
              onPressed: () => Navigator.of(context).pushNamed(AppRoutes.botSettingsPath(bot.id)),
            ),
          ],
        ),
      ],
      children: <Widget>[
        // Hero avatar with soft glow matching 06-bot-details.html
        Container(
          margin: const EdgeInsets.fromLTRB(14, 4, 14, 12),
          padding: const EdgeInsets.fromLTRB(16, 22, 16, 18),
          decoration: BoxDecoration(
            borderRadius: BorderRadius.circular(20),
            gradient: RadialGradient(
              center: const Alignment(0, -0.35),
              radius: 0.95,
              colors: <Color>[
                bot.avatar.color.body.withValues(alpha: theme.isDark ? 0.24 : 0.16),
                p.settingsSurface,
              ],
            ),
            border: Border.all(color: p.settingsBorder, width: 0.5),
          ),
          child: Column(
            children: <Widget>[
              BotAvatar(
                spec: bot.avatar,
                size: 76,
                active: bot.working,
                imageBytes: controller.avatarBytesFor(bot.avatarUrl),
              ),
              const SizedBox(height: 12),
              Text(bot.name.resolve(s.locale), style: theme.typography.pageTitle.copyWith(fontSize: 20)),
              const SizedBox(height: 4),
              Text(
                bot.description.resolve(s.locale),
                style: theme.typography.caption,
                textAlign: TextAlign.center,
              ),
              const SizedBox(height: 8),
              StatusPill(
                label: bot.working ? s.tr('正在工作 · 在线', 'Working · Online') : s.tr('在线 · 仅本人独占', 'Online · Private'),
                tone: bot.working ? StatusTone.success : StatusTone.neutral,
              ),
              const SizedBox(height: 16),
              Row(
                mainAxisAlignment: MainAxisAlignment.spaceEvenly,
                children: <Widget>[
                  _QuickActionTile(
                    icon: BotSeatIcons.message,
                    label: s.tr('对话', 'Chat'),
                    onTap: () {
                      if (conv != null) Navigator.of(context).pushNamed(AppRoutes.chatPath(conv.id));
                    },
                  ),
                  _QuickActionTile(
                    icon: BotSeatIcons.phone,
                    label: s.tr('通话', 'Call'),
                    onTap: () => _showToast(s.tr('实时语音模块将在阶段 4 启用', 'Live Voice launches in Stage 4')),
                  ),
                  _QuickActionTile(
                    icon: BotSeatIcons.display,
                    label: s.tr('云电脑', 'Computer'),
                    onTap: () => _showToast(s.tr('云电脑只读/接管视图将在阶段 4 启用', 'Cloud Computer launches in Stage 4')),
                  ),
                  _QuickActionTile(
                    key: const ValueKey<String>('bot-duplicate-btn'),
                    icon: BotSeatIcons.copy,
                    label: s.tr('复制', 'Duplicate'),
                    onTap: () => _showToast(s.tr('已复制角色模板并创建新机器人', 'Duplicated as new personal bot')),
                  ),
                ],
              ),
            ],
          ),
        ),
        if (_toast != null)
          Padding(
            padding: const EdgeInsets.fromLTRB(18, 0, 18, 8),
            child: Text(_toast!, style: theme.typography.caption.copyWith(color: p.link)),
          ),
        if (tasks.isNotEmpty)
          GroupedSection(
            header: s.tr('正在进行（${tasks.length}）', 'ACTIVE TASKS (${tasks.length})'),
            children: <Widget>[
              for (final t in tasks)
                GroupedRow(
                  title: t.title.resolve(s.locale),
                  subtitle: t.detail.resolve(s.locale),
                  value: t.queued
                      ? s.tr('排队中', 'Queued')
                      : (t.step != null && t.totalSteps != null ? '${t.step}/${t.totalSteps}' : null),
                ),
            ],
          ),
        GroupedSection(
          header: s.tr('记忆与资料', 'MEMORY & LIBRARY'),
          children: <Widget>[
            GroupedRow(
              title: s.tr('独立记忆与梦境复盘', 'Memory & Dream Review'),
              subtitle: s.tr('长期事实、工作偏好与入梦整理', 'Facts, preferences & dream curation'),
              icon: BotSeatIcons.sparkle,
              value: s.tr('${bot.memoryCount > 0 ? bot.memoryCount : memories.length} 条', '${bot.memoryCount > 0 ? bot.memoryCount : memories.length} items'),
              showChevron: true,
              onTap: () => Navigator.of(context).pushNamed(AppRoutes.botMemoryPath(bot.id)),
            ),
            GroupedRow(
              title: s.tr('专属资料库', 'Bot Library'),
              subtitle: s.tr('该机器人产出与引用的全部文档', 'Documents generated or referenced'),
              icon: BotSeatIcons.book,
              value: '${lib.length}',
              showChevron: true,
              onTap: () => Navigator.of(context).pushNamed(AppRoutes.botLibraryPath(bot.id)),
            ),
          ],
        ),
        GroupedSection(
          header: s.tr('定时例行任务', 'ROUTINES'),
          children: <Widget>[
            if (routines.isEmpty)
              GroupedRow(
                title: s.tr('暂无例行任务', 'No routines configured'),
                subtitle: s.tr('点击前往例行任务中心创建', 'Tap to open Routines'),
                showChevron: true,
                onTap: () => Navigator.of(context).pushNamed(AppRoutes.routines),
              )
            else
              for (final r in routines)
                GroupedRow(
                  title: r.title.resolve(s.locale),
                  subtitle: r.schedule.resolve(s.locale),
                  trailing: CapsuleToggle(
                    value: r.enabled,
                    onChanged: (_) => controller.toggleRoutine(r.id),
                  ),
                ),
          ],
        ),
      ],
    );
  }
}

class _QuickActionTile extends StatelessWidget {
  const _QuickActionTile({super.key, required this.icon, required this.label, required this.onTap});

  final IconData icon;
  final String label;
  final VoidCallback onTap;

  @override
  Widget build(BuildContext context) {
    final theme = BotSeatTheme.of(context);
    final p = theme.palette;
    return GestureDetector(
      onTap: () {
        playHaptic(HapticEffect.lightTap);
        onTap();
      },
      child: SizedBox(
        width: 68,
        child: Column(
          children: <Widget>[
            Container(
              width: 44,
              height: 44,
              decoration: BoxDecoration(color: p.surface, shape: BoxShape.circle),
              child: Icon(icon, size: 20, color: p.text),
            ),
            const SizedBox(height: 5),
            Text(label, style: theme.typography.caption.copyWith(color: p.text)),
          ],
        ),
      ),
    );
  }
}
