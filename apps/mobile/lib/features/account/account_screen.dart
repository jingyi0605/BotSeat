import 'package:botseat_mobile/design_system/design_system.dart';
import 'package:botseat_mobile/l10n/app_strings.dart';
import 'package:botseat_mobile/live/live_backend_service.dart';
import 'package:botseat_mobile/router/app_routes.dart';
import 'package:botseat_mobile/state/app_state.dart';
import 'package:flutter/widgets.dart';

import '../settings/shell_kit.dart';

/// `/account` — saved personal & enterprise spaces, one-tap switch, exit
/// enterprise with confirmation sheet, and fail-closed paused banner.
class AccountScreen extends StatelessWidget {
  const AccountScreen({super.key});

  Future<void> _confirmExitEnterprise(BuildContext context, AppController controller, SavedSpace space) async {
    final s = S.of(context);
    await showLiquidGlassSheet<void>(
      context: context,
      builder: (sheetCtx) {
        final theme = BotSeatTheme.of(sheetCtx);
        return Padding(
          padding: const EdgeInsets.fromLTRB(20, 8, 20, 24),
          child: Column(
            mainAxisSize: MainAxisSize.min,
            crossAxisAlignment: CrossAxisAlignment.stretch,
            children: <Widget>[
              Text(s.tr('退出企业空间', 'Leave Enterprise Space'), style: theme.typography.pageTitle),
              const SizedBox(height: 8),
              Text(
                s.tr(
                  '退出「${space.enterpriseName ?? space.name.zh}」将立即清理本地加密缓存并切断企业连接，且不会把企业数据同步到个人空间。',
                  'Leaving "${space.enterpriseName ?? space.name.en}" wipes its local encrypted partition immediately without moving any data to personal spaces.',
                ),
                style: theme.typography.body.copyWith(color: theme.palette.muted),
              ),
              const SizedBox(height: 18),
              Row(
                children: <Widget>[
                  Expanded(
                    child: PrimaryActionPill(
                      label: s.cancel,
                      secondary: true,
                      expand: true,
                      onPressed: () => Navigator.of(sheetCtx).pop(),
                    ),
                  ),
                  const SizedBox(width: 10),
                  Expanded(
                    child: PrimaryActionPill(
                      key: const ValueKey<String>('confirm-exit-enterprise'),
                      label: s.tr('确认退出', 'Leave'),
                      expand: true,
                      onPressed: () {
                        controller.removeSpace(space.id);
                        Navigator.of(sheetCtx).pop();
                      },
                    ),
                  ),
                ],
              ),
            ],
          ),
        );
      },
    );
  }

  @override
  Widget build(BuildContext context) {
    final controller = AppScope.of(context);
    final s = S.of(context);
    final theme = BotSeatTheme.of(context);
    final p = theme.palette;
    final user = controller.user;
    final active = controller.activeSpace;

    return ShellPage(
      title: s.tr('账号与空间', 'Account & Spaces'),
      children: <Widget>[
        if (controller.enterpriseFailClosed)
          Container(
            key: const ValueKey<String>('enterprise-fail-closed-banner'),
            margin: const EdgeInsets.fromLTRB(14, 4, 14, 10),
            padding: const EdgeInsets.all(14),
            decoration: BoxDecoration(
              color: p.status(StatusTone.overdue).background,
              borderRadius: BorderRadius.circular(14),
              border: Border.all(color: p.danger.withValues(alpha: 0.35), width: 0.8),
            ),
            child: Column(
              crossAxisAlignment: CrossAxisAlignment.start,
              children: <Widget>[
                Row(
                  children: <Widget>[
                    Icon(BotSeatIcons.shield, size: 18, color: p.danger),
                    const SizedBox(width: 8),
                    Expanded(
                      child: Text(
                        s.tr('企业 Hub 已断开（Fail-Closed 保护中）', 'Enterprise Hub Disconnected (Fail-Closed)'),
                        style: theme.typography.rowTitle.copyWith(color: p.danger),
                      ),
                    ),
                  ],
                ),
                const SizedBox(height: 6),
                Text(
                  s.tr(
                    '所有企业写操作已暂停，绝不会自动回退到个人服务器。请等待企业网络恢复或手动切换空间。',
                    'Enterprise writes are paused and will never fall back to a personal server. Reconnect or switch spaces manually.',
                  ),
                  style: theme.typography.caption.copyWith(color: p.text),
                ),
                const SizedBox(height: 10),
                PrimaryActionPill(
                  label: s.tr('重新连接企业 Hub', 'Reconnect Enterprise Hub'),
                  onPressed: () => controller.setEnterpriseFailClosed(false),
                ),
              ],
            ),
          ),
        GroupedSection(
          header: s.tr('当前登录', 'ACTIVE ACCOUNT'),
          children: <Widget>[
            GroupedRow(
              title: user?.displayName ?? s.tr('未登录', 'Signed out'),
              subtitle: user == null
                  ? s.tr('点击下方添加或登录空间', 'Add or sign in to a space below')
                  : '@${user.username} · ${controller.serverUrl}',
              leading: Container(
                width: 40,
                height: 40,
                alignment: Alignment.center,
                decoration: BoxDecoration(color: p.primary, shape: BoxShape.circle),
                child: Text(
                  user?.initial ?? '?',
                  style: theme.typography.rowTitle.copyWith(color: p.onPrimary),
                ),
              ),
              trailing: active == null
                  ? null
                  : StatusPill(
                      label: active.isEnterprise ? s.tr('企业空间', 'Enterprise') : s.tr('个人空间', 'Personal'),
                      tone: active.isEnterprise ? StatusTone.pendingApproval : StatusTone.neutral,
                    ),
            ),
          ],
        ),
        GroupedSection(
          header: s.tr('已保存空间（物理分库隔离）', 'SAVED SPACES (ISOLATED)'),
          footer: s.tr(
            '个人空间与企业空间使用独立加密数据库，切换零串扰。',
            'Personal and enterprise spaces use physically separate encrypted databases.',
          ),
          children: <Widget>[
            for (final space in controller.savedSpaces)
              GroupedRow(
                key: ValueKey<String>('space-row-${space.id}'),
                title: space.name.resolve(s.locale),
                subtitle: space.serverUrl,
                icon: space.isEnterprise ? BotSeatIcons.house : BotSeatIcons.person,
                trailing: Row(
                  mainAxisSize: MainAxisSize.min,
                  children: <Widget>[
                    if (space.id == active?.id)
                      StatusPill(label: s.tr('当前', 'Active'), tone: StatusTone.success),
                    if (space.isEnterprise) ...<Widget>[
                      const SizedBox(width: 6),
                      GestureDetector(
                        key: ValueKey<String>('leave-space-${space.id}'),
                        onTap: () => _confirmExitEnterprise(context, controller, space),
                        child: Padding(
                          padding: const EdgeInsets.all(6),
                          child: Icon(BotSeatIcons.trash, size: 17, color: p.danger),
                        ),
                      ),
                    ],
                  ],
                ),
                onTap: () {
                  final live = LiveBackendService.maybeOf(controller);
                  if (live != null && controller.isLive) {
                    live.switchSpace(space.id);
                  } else {
                    controller.switchSpace(space.id);
                  }
                },
              ),
            GroupedRow(
              key: const ValueKey<String>('add-space-row'),
              title: s.tr('添加或连接新空间', 'Add or connect space'),
              subtitle: s.tr('连接个人服务器或企业 BotSeat Hub', 'Personal server or Enterprise Hub'),
              icon: BotSeatIcons.plus,
              showChevron: true,
              onTap: () => Navigator.of(context).pushNamed(AppRoutes.login),
            ),
          ],
        ),
        if (controller.isEnterprise)
          GroupedSection(
            header: s.tr('企业容灾模拟（调试）', 'ENTERPRISE GUARD'),
            children: <Widget>[
              GroupedRow(
                title: s.tr('模拟企业 Hub 断连（Fail-Closed）', 'Simulate Hub Disconnect (Fail-Closed)'),
                icon: BotSeatIcons.shield,
                trailing: CapsuleToggle(
                  value: controller.enterpriseFailClosed,
                  onChanged: controller.setEnterpriseFailClosed,
                ),
              ),
            ],
          ),
        if (controller.isSignedIn)
          GroupedSection(
            margin: const EdgeInsets.only(top: 16),
            children: <Widget>[
              GroupedRow(
                title: s.signOut,
                icon: BotSeatIcons.lock,
                destructive: true,
                iconColor: p.danger,
                onTap: () {
                  final live = LiveBackendService.maybeOf(controller);
                  if (live != null && controller.isLive) {
                    live.signOutActive();
                  } else {
                    controller.signOut();
                  }
                  Navigator.of(context).pushNamedAndRemoveUntil(AppRoutes.login, (_) => false);
                },
              ),
            ],
          ),
      ],
    );
  }
}
