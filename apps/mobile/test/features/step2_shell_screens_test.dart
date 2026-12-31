import 'package:botseat_mobile/design_system/design_system.dart';
import 'package:botseat_mobile/dev/stage1_harness.dart';
import 'package:botseat_mobile/features/outcomes/outcomes_workspace_screen.dart';
import 'package:botseat_mobile/features/settings/model_settings_screen.dart';
import 'package:botseat_mobile/features/settings/settings_screen.dart';
import 'package:botseat_mobile/l10n/app_strings.dart';
import 'package:botseat_mobile/router/app_routes.dart';
import 'package:botseat_mobile/state/app_state.dart';
import 'package:flutter/widgets.dart';
import 'package:flutter_test/flutter_test.dart';

import '../support/app_harness.dart';

Finder _keyPrefix(String prefix) => find.byWidgetPredicate((w) {
      final key = w.key;
      return key is ValueKey<String> && key.value.startsWith(prefix);
    });

/// The [CapsuleToggle] inside the row identified by [rowKey].
Finder _toggleIn(Finder row) => find.descendant(of: row, matching: find.byType(CapsuleToggle));

String _textOf(WidgetTester tester, String key) => tester.widget<Text>(byKey(key)).data ?? '';

void main() {
  group('DirectoryScreen (01)', () {
    testWidgets('pending capsule follows needsMeCount and hides at zero', (tester) async {
      useViewport(tester);
      final controller = makeController();
      await pumpRoute(tester, controller, AppRoutes.directory);

      expect(controller.needsMeCount, greaterThan(0));
      expect(byKey('directory-pending-capsule'), findsOneWidget);
      expect(
        find.descendant(of: byKey('directory-pending-capsule'), matching: find.text('${controller.needsMeCount}')),
        findsWidgets,
      );

      for (final item in List<NeedsMeItem>.of(controller.needsMe)) {
        controller.resolveNeedsMe(item.id);
        await pumpFrames(tester, frames: 3);
        if (controller.needsMeCount > 0) {
          expect(byKey('directory-pending-capsule'), findsOneWidget);
        }
      }
      expect(controller.needsMeCount, 0);
      expect(byKey('directory-pending-capsule'), findsNothing);
      expect(tester.takeException(), isNull);
      expectGlassBudget(tester);
      await disposeApp(tester, controller);
    });

    testWidgets('renders 5 pinned bots without duplicating them in Work & Life groups', (tester) async {
      useViewport(tester, logical: kTallViewport);
      final controller = makeController();
      await pumpRoute(tester, controller, AppRoutes.directory);

      expect(controller.pinnedBots, hasLength(5));
      expect(find.text('置顶'), findsNothing);
      expect(_keyPrefix('pinned-'), findsNWidgets(5));
      // Bottom-left account capsule shows username/avatar instead of gear icon.
      expect(byKey('directory-settings'), findsOneWidget);
      expect(byKey('directory-account-name'), findsOneWidget);
      expect(find.descendant(of: byKey('directory-settings'), matching: find.byIcon(BotSeatIcons.gear)), findsNothing);
      final pinnedBotIds = controller.pinnedBots.map((b) => b.id).toSet();
      for (final bot in controller.pinnedBots) {
        expect(byKey('pinned-${bot.id}'), findsOneWidget);
      }

      expect(byKey('directory-section-work'), findsOneWidget);
      expect(byKey('directory-section-life'), findsOneWidget);
      final work = controller.conversationsIn(ConversationSection.work);
      final life = controller.conversationsIn(ConversationSection.life);
      final unpinnedWork =
          work.where((c) => c.isGroup || c.botIds.isEmpty || !pinnedBotIds.contains(c.botIds.first)).toList();
      final unpinnedLife =
          life.where((c) => c.isGroup || c.botIds.isEmpty || !pinnedBotIds.contains(c.botIds.first)).toList();
      expect(unpinnedWork, isNotEmpty);
      expect(unpinnedLife, isNotEmpty);

      for (final c in <ConversationSummary>[...work, ...life]) {
        final isPinnedDm = !c.isGroup && c.botIds.isNotEmpty && pinnedBotIds.contains(c.botIds.first);
        expect(byKey('conv-row-${c.id}'), isPinnedDm ? findsNothing : findsOneWidget, reason: c.id);
      }

      // Collapsing Work hides only unpinned Work rows.
      await tapAndPump(tester, byKey('directory-section-work'));
      expect(byKey('conv-row-${unpinnedWork.first.id}'), findsNothing);
      expect(byKey('conv-row-${unpinnedLife.first.id}'), findsOneWidget);
      await tapAndPump(tester, byKey('directory-section-work'));
      expect(byKey('conv-row-${unpinnedWork.first.id}'), findsOneWidget);
      expect(tester.takeException(), isNull);
      await disposeApp(tester, controller);
    });

    testWidgets('server sidebar layout excludes pinned bots from sections and ungrouped list', (tester) async {
      useViewport(tester, logical: kTallViewport);
      final controller = AppController(seed: AppSeed.empty(), connectionMode: ConnectionMode.liveBackend);
      controller.applyBots(const <BotProfile>[
        BotProfile(
          id: 'bot-xuetu',
          name: LocalizedText.same('雪兔'),
          avatar: BotAvatarSpec(BotAvatarColor.blue, BotAvatarShape.round),
          description: LocalizedText.same('主助手'),
          dmChannelId: 'ch-xuetu',
        ),
        BotProfile(
          id: 'bot-xunfeng',
          name: LocalizedText.same('寻风'),
          avatar: BotAvatarSpec(BotAvatarColor.purple, BotAvatarShape.round),
          description: LocalizedText.same('搜索'),
          dmChannelId: 'ch-xunfeng',
        ),
        BotProfile(
          id: 'bot-xiaozao',
          name: LocalizedText.same('小灶'),
          avatar: BotAvatarSpec(BotAvatarColor.green, BotAvatarShape.round),
          description: LocalizedText.same('做饭'),
          dmChannelId: 'ch-xiaozao',
        ),
        BotProfile(
          id: 'bot-qinghe',
          name: LocalizedText.same('青禾'),
          avatar: BotAvatarSpec(BotAvatarColor.amber, BotAvatarShape.round),
          description: LocalizedText.same('助手'),
          dmChannelId: 'ch-qinghe',
        ),
      ]);
      controller.applyConversations(const <ConversationSummary>[
        ConversationSummary(
          id: 'ch-xiaozao',
          title: LocalizedText.same('小灶'),
          botIds: <String>['bot-xiaozao'],
          lastMessage: LocalizedText.same('hi'),
          timeLabel: LocalizedText.same('12/23'),
        ),
        ConversationSummary(
          id: 'ch-qinghe',
          title: LocalizedText.same('青禾'),
          botIds: <String>['bot-qinghe'],
          lastMessage: LocalizedText.same('hi'),
          timeLabel: LocalizedText.same('12/24'),
        ),
        ConversationSummary(
          id: 'ch-xunfeng',
          title: LocalizedText.same('寻风'),
          botIds: <String>['bot-xunfeng'],
          lastMessage: LocalizedText.same('hi'),
          timeLabel: LocalizedText.same('12/23'),
        ),
        ConversationSummary(
          id: 'ch-xuetu',
          title: LocalizedText.same('雪兔'),
          botIds: <String>['bot-xuetu'],
          lastMessage: LocalizedText.same('hi'),
          timeLabel: LocalizedText.same('12/22'),
        ),
      ]);
      controller.applySidebarLayout(
        pinnedIds: const <String>['ch-xuetu', 'ch-xunfeng'],
        sections: const <SidebarSectionSpec>[SidebarSectionSpec(id: 'sec-life', name: '生活爱好')],
        sectionByChannel: const <String, String>{'ch-xiaozao': 'sec-life'},
      );

      await pumpRoute(tester, controller, AppRoutes.directory);

      expect(byKey('pinned-bot-xuetu'), findsOneWidget);
      expect(byKey('pinned-bot-xunfeng'), findsOneWidget);
      expect(byKey('conv-row-ch-xuetu'), findsNothing);
      expect(byKey('conv-row-ch-xunfeng'), findsNothing);
      expect(byKey('conv-row-ch-xiaozao'), findsOneWidget);
      expect(byKey('conv-row-ch-qinghe'), findsOneWidget);
      expect(tester.takeException(), isNull);
      await disposeApp(tester, controller);
    });

    testWidgets('keyboard insets on a pushed chat do not rebuild the offstage directory', (tester) async {
      useViewport(tester);
      final controller = makeController();
      await pumpRoute(tester, controller, AppRoutes.directory);
      final row = find.byWidgetPredicate((w) => w.key is ValueKey<String> && (w.key! as ValueKey<String>).value.startsWith('conv-row-'));
      await tester.tap(row.first);
      await pumpFrames(tester, frames: 10);
      expect(byKey('chat-thread'), findsOneWidget);
      final directoryList = find.byKey(const ValueKey<String>('directory-list'), skipOffstage: false).first;
      final before = tester.widget(directoryList);

      // A keyboard animation frame: the device reports both a view inset and a reduced padding.
      tester.view.viewInsets = const FakeViewPadding(bottom: 300 * 3);
      tester.view.padding = const FakeViewPadding(top: 59 * 3);
      await tester.pump();

      expect(identical(tester.widget(directoryList), before), isTrue);
      tester.view.resetViewInsets();
      await disposeApp(tester, controller);
    });

    testWidgets('72dp right swipe opens Settings, left swipe opens Outcomes', (tester) async {
      useViewport(tester);
      final controller = makeController();
      await pumpRoute(tester, controller, AppRoutes.directory);
      final list = byKey('directory-list');

      // A short slow drag below the 72dp threshold stays on the directory.
      await tester.timedDrag(list, const Offset(48, 0), const Duration(milliseconds: 900));
      await pumpFrames(tester, frames: 8);
      expect(find.byType(SettingsScreen), findsNothing);
      expect(find.byType(OutcomesWorkspaceScreen), findsNothing);

      // Slow drag past 72dp → Settings drawer.
      await tester.timedDrag(list, const Offset(96, 0), const Duration(milliseconds: 900));
      await pumpFrames(tester, frames: 10);
      expect(find.byType(SettingsScreen), findsOneWidget);

      // Settings drawer closes with the mirrored (left) swipe.
      await tester.timedDrag(byKey('settings-screen'), const Offset(-96, 0), const Duration(milliseconds: 900));
      await pumpFrames(tester, frames: 10);
      expect(find.byType(SettingsScreen), findsNothing);

      // Slow drag left past 72dp → Outcomes workspace.
      await tester.timedDrag(list, const Offset(-96, 0), const Duration(milliseconds: 900));
      await pumpFrames(tester, frames: 10);
      expect(find.byType(OutcomesWorkspaceScreen), findsOneWidget);
      expect(tester.takeException(), isNull);
      expectGlassBudget(tester);
      await disposeApp(tester, controller);
    });
  });

  group('SettingsScreen (02)', () {
    const writeEntries = <String>[
      'settings-ai-models',
      'settings-image-gen',
      'settings-tools',
    ];

    testWidgets('account card opens next-level AccountScreen to switch personal ↔ enterprise and hide model writes',
        (tester) async {
      useViewport(tester, logical: kTallViewport);
      final controller = makeController();
      await pumpRoute(tester, controller, AppRoutes.settings);

      expect(controller.isEnterprise, isFalse);
      for (final key in writeEntries) {
        expect(byKey(key), findsOneWidget, reason: key);
      }
      expect(byKey('settings-token-usage'), findsOneWidget);
      // Inline space switcher pills & "+ 切换/添加" button are removed from SettingsScreen.
      expect(byKey('settings-space-space-personal'), findsNothing);
      expect(byKey('settings-space-$kEnterpriseSpaceId'), findsNothing);
      expect(byKey('settings-space-add'), findsNothing);

      // Tapping the user card opens AccountScreen where spaces can be switched.
      await tapAndPump(tester, byKey('settings-account-card-tap'), frames: 12);
      expect(byKey('account-screen'), findsOneWidget);
      expect(byKey('space-row-$kEnterpriseSpaceId'), findsOneWidget);

      await tapAndPump(tester, byKey('space-row-$kEnterpriseSpaceId'), frames: 12);
      expect(controller.isEnterprise, isTrue);
      expect(controller.modelSettingsVisible, isFalse);
      // Switching spaces navigates directly to the bot list (/directory).
      expect(byKey('directory-list'), findsOneWidget);

      // Re-open SettingsScreen via the bottom-left account capsule and verify enterprise hides model writes.
      await tapAndPump(tester, byKey('directory-settings'), frames: 12);
      expect(byKey('settings-screen'), findsOneWidget);
      for (final key in writeEntries) {
        expect(byKey(key), findsNothing, reason: key);
      }
      // Token usage stays, as a read-only entry.
      expect(byKey('settings-token-usage'), findsOneWidget);
      expect(find.descendant(of: byKey('settings-token-usage'), matching: find.text('只读')), findsOneWidget);

      // Switch back to personal via AccountScreen -> navigates to /directory -> open Settings.
      await tapAndPump(tester, byKey('settings-account-card-tap'), frames: 12);
      await tapAndPump(tester, byKey('space-row-space-personal'), frames: 12);
      expect(byKey('directory-list'), findsOneWidget);
      await tapAndPump(tester, byKey('directory-settings'), frames: 12);
      expect(controller.isEnterprise, isFalse);
      for (final key in writeEntries) {
        expect(byKey(key), findsOneWidget, reason: key);
      }
      expect(tester.takeException(), isNull);
      expectGlassBudget(tester);
      await disposeApp(tester, controller);
    });

    testWidgets('live mode ModelSettingsScreen hides mock 312ms latency and empty fast model', (tester) async {
      useViewport(tester, logical: kTallViewport);
      final controller = AppController(seed: AppSeed.empty(), connectionMode: ConnectionMode.liveBackend);
      controller.updateSettings(
        (c) => c.copyWith(
          defaultProviderId: 'deepseek-api',
          defaultModel: 'deepseek-chat',
          defaultReasoning: 'high',
          quickModel: '',
        ),
      );
      controller.applyProviders(const <ModelProviderSummary>[
        ModelProviderSummary(
          id: 'deepseek-api',
          name: 'DeepSeek',
          detail: LocalizedText.same('https://api.deepseek.com'),
        ),
      ]);
      await pumpRoute(tester, controller, AppRoutes.settingsModels);

      expect(byKey('model-settings-screen'), findsOneWidget);
      expect(find.text('deepseek-chat'), findsOneWidget);
      expect(find.textContaining('DeepSeek · 所有机器人的默认模型'), findsOneWidget);
      expect(byKey('model-fast'), findsNothing);
      expect(find.textContaining('312 ms'), findsNothing);
      expect(find.text('尚未测试当前模型连通性'), findsOneWidget);
      expect(tester.takeException(), isNull);
      await disposeApp(tester, controller);
    });

    testWidgets('cleaned-up SettingsScreen omits removed entries and places updates in its own group', (tester) async {
      useViewport(tester, logical: kTallViewport);
      final controller = makeController();
      await pumpRoute(tester, controller, AppRoutes.settings);

      // Removed entries must not appear on the settings page.
      for (final removedKey in const <String>[
        'settings-sidebar',
        'settings-bot-notifications-toggle',
        'settings-plugins',
        'settings-templates',
        'settings-account',
        'settings-outbox',
      ]) {
        expect(byKey(removedKey), findsNothing, reason: removedKey);
      }

      // Kept entries and top account card stay present.
      expect(byKey('settings-account-card'), findsOneWidget);
      expect(byKey('settings-notifications'), findsOneWidget);
      expect(byKey('settings-timezone'), findsOneWidget);
      expect(byKey('settings-calendar'), findsOneWidget);
      expect(byKey('settings-routines'), findsOneWidget);
      expect(byKey('settings-network-sharing'), findsOneWidget);

      // Updates lives in its own standalone group with its own header.
      final updatesGroup = byKey('settings-updates-group');
      expect(updatesGroup, findsOneWidget);
      expect(find.descendant(of: updatesGroup, matching: find.text('更新')), findsOneWidget);
      expect(find.descendant(of: updatesGroup, matching: byKey('settings-updates')), findsOneWidget);
      expect(find.descendant(of: updatesGroup, matching: find.byType(GroupedRow)), findsOneWidget);

      // Settings search matches updates and does not surface removed entries.
      await tapAndPump(tester, byKey('settings-search'));
      await tester.enterText(byKey('settings-search-field'), '更新');
      await pumpFrames(tester, frames: 2);
      expect(byKey('settings-updates'), findsOneWidget);
      expect(byKey('settings-notifications'), findsNothing);

      for (final removedQuery in const <String>['整理会话', '插件', '角色模板', '消息发件箱', '账户与空间']) {
        await tester.enterText(byKey('settings-search-field'), removedQuery);
        await pumpFrames(tester, frames: 2);
        expect(find.byType(GroupedRow), findsNothing, reason: removedQuery);
      }

      expect(tester.takeException(), isNull);
      await disposeApp(tester, controller);
    });

    testWidgets('Developer entry opens the Stage 1 harness route', (tester) async {
      useViewport(tester, logical: kTallViewport);
      final controller = makeController();
      await pumpRoute(tester, controller, AppRoutes.settings);

      expect(byKey('settings-stage1-harness'), findsOneWidget);
      await tapAndPump(tester, byKey('settings-stage1-harness'), frames: 12);
      expect(find.byType(Stage1HarnessPage), findsOneWidget);
      expect(tester.takeException(), isNull);
      await disposeApp(tester, controller);
    });

    testWidgets('Display mode defaults to Normal and toggles between Normal and Compact in zh and en', (tester) async {
      useViewport(tester, logical: const Size(375, 812));
      final controller = makeController();
      await pumpRoute(tester, controller, AppRoutes.settings);

      expect(controller.displayMode, DisplayMode.normal);
      final seg = byKey('settings-display-mode-seg');
      expect(seg, findsOneWidget);
      expect(find.descendant(of: seg, matching: find.text('正常')), findsOneWidget);
      expect(find.descendant(of: seg, matching: find.text('紧凑')), findsOneWidget);

      final normalThemeRowHeight = tester.getSize(byKey('settings-notifications')).height;
      final normalTextScale = MediaQuery.textScalerOf(tester.element(seg)).scale(14);
      expect(normalTextScale, closeTo(14 * BotSeatDensity.normal.textScale, 1e-6));

      await tapAndPump(tester, find.descendant(of: seg, matching: find.text('紧凑')), frames: 6);
      expect(controller.displayMode, DisplayMode.compact);
      final compactThemeRowHeight = tester.getSize(byKey('settings-notifications')).height;
      final compactTextScale = MediaQuery.textScalerOf(tester.element(seg)).scale(14);
      expect(compactTextScale, closeTo(14.0, 1e-6));
      expect(compactThemeRowHeight, lessThan(normalThemeRowHeight));

      // Verify English labels fit cleanly without overflow on a narrow 375pt phone screen.
      controller.locale = AppLocale.en;
      await pumpFrames(tester, frames: 4);
      expect(find.text('Display mode'), findsOneWidget);
      expect(find.descendant(of: seg, matching: find.text('Normal')), findsOneWidget);
      expect(find.descendant(of: seg, matching: find.text('Compact')), findsOneWidget);

      await tapAndPump(tester, find.descendant(of: seg, matching: find.text('Normal')), frames: 6);
      expect(controller.displayMode, DisplayMode.normal);

      // Settings search matches Display mode (and toggling preserves active search state).
      await tapAndPump(tester, byKey('settings-search'));
      await tester.drag(find.byType(ListView), const Offset(0, 400));
      await pumpFrames(tester, frames: 2);
      await tester.enterText(byKey('settings-search-field'), 'Display mode');
      await pumpFrames(tester, frames: 2);
      expect(byKey('settings-display-mode-seg'), findsOneWidget);
      expect(byKey('settings-notifications'), findsNothing);

      // Also exposed on the standalone /settings/appearance route.
      await disposeApp(tester, controller);
      final appearanceController = makeController();
      await pumpRoute(tester, appearanceController, AppRoutes.settingsAppearance);
      expect(byKey('appearance-screen'), findsOneWidget);
      expect(byKey('settings-display-mode-seg'), findsOneWidget);
      expect(tester.takeException(), isNull);
      await disposeApp(tester, appearanceController);
    });
  });

  group('ModelSettingsScreen (03) & TokenUsageScreen (03b)', () {
    testWidgets('personal model settings list providers; enterprise shows Hub notice', (tester) async {
      useViewport(tester, logical: kTallViewport);
      final personal = makeController();
      await pumpRoute(tester, personal, AppRoutes.settingsModels);
      expect(byKey('model-settings-screen'), findsOneWidget);
      expect(byKey('model-default-name'), findsOneWidget);
      for (final provider in personal.providers) {
        expect(byKey('provider-${provider.id}'), findsOneWidget, reason: provider.id);
      }
      expect(byKey(kEnterpriseModelManagedByHub), findsNothing);
      await disposeApp(tester, personal);

      final enterprise = makeController(enterprise: true);
      await pumpRoute(tester, enterprise, AppRoutes.settingsModels);
      expect(byKey(kEnterpriseModelManagedByHub), findsOneWidget);
      expect(byKey('model-settings-screen'), findsNothing);
      expect(byKey('model-add-provider'), findsNothing);
      expect(byKey('model-change'), findsNothing);
      expect(tester.takeException(), isNull);
      await disposeApp(tester, enterprise);
    });

    for (final enterprise in <bool>[false, true]) {
      testWidgets('token usage shows personal usage only (${enterprise ? 'enterprise' : 'personal'})', (tester) async {
        useViewport(tester, logical: kTallViewport);
        final controller = makeController(enterprise: enterprise);
        await pumpRoute(tester, controller, AppRoutes.settingsTokenUsage);

        expect(byKey('token-usage-screen'), findsOneWidget);
        expect(byKey('token-usage-header'), findsOneWidget);
        expect(byKey('token-usage-readonly'), enterprise ? findsOneWidget : findsNothing);
        expect(
          find.descendant(of: byKey('token-usage-header'), matching: find.text(enterprise ? '星河科技' : '个人空间')),
          findsOneWidget,
        );
        // Personal figures; unknown stays "未知", never 0.
        expect(_textOf(tester, 'token-today-value'), '180,000');
        expect(_textOf(tester, 'token-week-value'), '936,000');
        expect(_textOf(tester, 'token-last-month-value'), '未知');
        // Never an enterprise total or quota.
        expect(find.textContaining(RegExp('配额|额度|企业总|全员|[Qq]uota|[Oo]rg(anization)? total')), findsNothing);
        expect(tester.takeException(), isNull);
        expectGlassBudget(tester);
        await disposeApp(tester, controller);
      });
    }
  });

  group('PluginsScreen (04)', () {
    testWidgets('Catalog / Installed segmented toggle filters rows', (tester) async {
      useViewport(tester, logical: kTallViewport);
      final controller = makeController();
      await pumpRoute(tester, controller, AppRoutes.plugins);

      final notInstalled = controller.plugins.where((p) => p.state == PluginConnectionState.notInstalled).toList();
      final installed = controller.plugins.where((p) => p.state != PluginConnectionState.notInstalled).toList();
      expect(notInstalled, isNotEmpty);
      expect(installed, isNotEmpty);
      expect(byKey('plugins-tab-seg'), findsOneWidget);
      expect(_keyPrefix('featured-'), findsWidgets);

      await tapAndPump(tester, find.descendant(of: byKey('plugins-tab-seg'), matching: find.textContaining('已安装')));
      for (final p in installed) {
        expect(byKey('plugin-row-${p.id}'), findsOneWidget, reason: p.id);
      }
      for (final p in notInstalled) {
        expect(byKey('plugin-row-${p.id}'), findsNothing, reason: p.id);
      }
      expect(_keyPrefix('featured-'), findsNothing);

      await tapAndPump(tester, find.descendant(of: byKey('plugins-tab-seg'), matching: find.text('目录')));
      expect(_keyPrefix('featured-'), findsWidgets);
      expect(tester.takeException(), isNull);
      expectGlassBudget(tester);
      await disposeApp(tester, controller);
    });

    testWidgets('Custom MCP sheet validates JSON and installs the server', (tester) async {
      useViewport(tester);
      final controller = makeController();
      await pumpRoute(tester, controller, AppRoutes.plugins);

      await tapAndPump(tester, byKey('plugins-add-custom-mcp'), frames: 10);
      expect(byKey('custom-mcp-json'), findsOneWidget);

      await tester.enterText(byKey('custom-mcp-json'), '{ not json');
      await tester.pump();
      await tapAndPump(tester, byKey('custom-mcp-submit'));
      expect(byKey('custom-mcp-error'), findsOneWidget);

      await tester.enterText(
          byKey('custom-mcp-json'), '{"mcpServers": {"team-kb": {"url": "https://mcp.example.com/sse"}}}');
      await tester.pump();
      expect(byKey('custom-mcp-error'), findsNothing);
      await tapAndPump(tester, byKey('custom-mcp-submit'), frames: 10);

      expect(byKey('custom-mcp-json'), findsNothing);
      expect(controller.plugins.any((p) => p.id == 'custom-mcp-team-kb'), isTrue);
      expect(byKey('plugin-row-custom-mcp-team-kb'), findsOneWidget);
      expect(tester.takeException(), isNull);
      await disposeApp(tester, controller);
    });
    testWidgets('Catalog lists third-party plugins with badges and the online market tab', (tester) async {
      useViewport(tester, logical: kTallViewport);
      final controller = makeController();
      await pumpRoute(tester, controller, AppRoutes.plugins);

      expect(find.descendant(of: byKey('plugins-tab-seg'), matching: find.text('在线市场')), findsOneWidget);
      const communityId = 'github:botseat-community/weather-helper';
      await tester.scrollUntilVisible(
        byKey('community-plugin-row-$communityId'),
        220,
        scrollable: find.byType(Scrollable).first,
      );
      await tester.pump();
      expect(byKey('plugins-third-party-section'), findsOneWidget);
      expect(byKey('third-party-logo-badge-$communityId'), findsOneWidget);
      expect(
        find.descendant(of: byKey('community-plugin-row-$communityId'), matching: find.textContaining('第三方插件')),
        findsOneWidget,
      );

      await tester.scrollUntilVisible(byKey('plugins-chip-third-party'), -220,
          scrollable: find.byType(Scrollable).first);
      await tapAndPump(tester, byKey('plugins-chip-third-party'));
      expect(_keyPrefix('featured-'), findsNothing);
      expect(byKey('community-plugin-row-$communityId'), findsOneWidget);
      expect(tester.takeException(), isNull);
      expectGlassBudget(tester);
      await disposeApp(tester, controller);
    });

    testWidgets('Online market installs a community plugin after local-package confirmation', (tester) async {
      useViewport(tester, logical: kTallViewport);
      final controller = makeController();
      await pumpRoute(tester, controller, AppRoutes.plugins);

      await tapAndPump(
        tester,
        find.descendant(of: byKey('plugins-tab-seg'), matching: find.text('在线市场')),
        frames: 6,
      );
      const communityId = 'github:botseat-community/weather-helper';
      expect(byKey('online-app-row-$communityId'), findsOneWidget);
      expect(byKey('online-app-row-mcp-registry:com.notion/mcp'), findsOneWidget);

      await tapAndPump(tester, byKey('online-app-row-$communityId'), frames: 10);
      expect(byKey('online-detail-install'), findsOneWidget);
      expect(byKey('online-field-DEFAULT_CITY'), findsOneWidget);
      expect(find.text('Shanghai'), findsOneWidget);
      expect(byKey('online-local-confirm'), findsOneWidget);

      // Install stays disabled until local package execution is confirmed.
      await tapAndPump(tester, byKey('online-detail-install'));
      expect(controller.plugins.any((p) => p.id == 'weather-helper'), isFalse);

      await tapAndPump(tester, byKey('online-local-confirm'));
      await tapAndPump(tester, byKey('online-detail-install'), frames: 10);

      expect(controller.plugins.any((p) => p.id == 'weather-helper' && p.isThirdParty), isTrue);
      expect(byKey('plugin-row-weather-helper'), findsOneWidget);
      expect(byKey('third-party-logo-badge-weather-helper'), findsOneWidget);
      expect(tester.takeException(), isNull);
      expectGlassBudget(tester);
      await disposeApp(tester, controller);
    });

    testWidgets('Plugin source settings manages sources, MCP, OpenAPI, Pipedream and Composio', (tester) async {
      useViewport(tester, logical: kTallViewport);
      final controller = makeController();
      await pumpRoute(tester, controller, AppRoutes.plugins);

      await tapAndPump(tester, byKey('plugins-source-settings'), frames: 10);
      for (final tab in <String>['sources', 'mcp', 'openapi', 'pipedream', 'composio']) {
        expect(byKey('source-settings-tab-$tab'), findsOneWidget, reason: tab);
      }
      expectGlassBudget(tester);

      final initialCount = controller.pluginSources.length;
      await tester.enterText(byKey('plugin-source-name'), '团队插件源');
      await tester.enterText(byKey('plugin-source-url'), 'https://plugins.team.example/index.json');
      await tester.pump();
      await tapAndPump(tester, byKey('plugin-source-submit'), frames: 6);
      expect(controller.pluginSources, hasLength(initialCount + 1));
      final added = controller.pluginSources.last;
      expect(byKey('plugin-source-row-${added.id}'), findsOneWidget);
      await tapAndPump(tester, byKey('plugin-source-toggle-${added.id}'));
      expect(controller.pluginSources.last.enabled, isFalse);
      await tapAndPump(tester, byKey('plugin-source-delete-${added.id}'));
      expect(controller.pluginSources, hasLength(initialCount));

      await tapAndPump(tester, byKey('source-settings-tab-openapi'));
      expect(byKey('openapi-name'), findsOneWidget);
      expect(byKey('openapi-spec'), findsOneWidget);
      await tapAndPump(tester, byKey('source-settings-tab-pipedream'));
      expect(byKey('pipedream-slug'), findsOneWidget);
      await tapAndPump(tester, byKey('source-settings-tab-composio'));
      expect(byKey('composio-api-key'), findsOneWidget);
      expectGlassBudget(tester);

      await tapAndPump(tester, byKey('source-settings-tab-mcp'));
      await tester.enterText(byKey('plugin-source-mcp-json'), '{ not json');
      await tester.pump();
      await tapAndPump(tester, byKey('plugin-source-submit'));
      expect(byKey('plugin-source-error'), findsOneWidget);
      await tester.enterText(
          byKey('plugin-source-mcp-json'), '{"mcpServers": {"ops-kb": {"url": "https://mcp.example.com/sse"}}}');
      await tester.pump();
      await tapAndPump(tester, byKey('plugin-source-submit'), frames: 10);

      expect(byKey('plugin-source-mcp-json'), findsNothing);
      expect(controller.plugins.any((p) => p.id == 'custom-mcp-ops-kb' && p.isThirdParty), isTrue);
      expect(byKey('plugin-row-custom-mcp-ops-kb'), findsOneWidget);
      expect(byKey('third-party-logo-badge-custom-mcp-ops-kb'), findsOneWidget);
      expect(
        find.descendant(of: byKey('plugin-row-custom-mcp-ops-kb'), matching: find.textContaining('第三方插件')),
        findsOneWidget,
      );
      expect(tester.takeException(), isNull);
      await disposeApp(tester, controller);
    });
  });

  group('Search & account', () {
    testWidgets('MessageSearchScreen filters by query and scope', (tester) async {
      useViewport(tester, logical: kTallViewport);
      final controller = makeController();
      await pumpRoute(tester, controller, AppRoutes.messageSearch);

      // Empty query lists every channel.
      for (final c in controller.conversations) {
        expect(byKey('search-ch-${c.id}'), findsOneWidget, reason: c.id);
      }

      await tester.enterText(byKey('global-search-input'), 'SAML');
      await pumpFrames(tester, frames: 3);
      expect(byKey('search-msg-m2'), findsOneWidget);
      expect(byKey('search-ch-conv-home'), findsNothing);

      // Library scope hides message hits.
      await tester.enterText(byKey('global-search-input'), '');
      await pumpFrames(tester, frames: 2);
      await tapAndPump(tester, find.text('资料库'));
      expect(_keyPrefix('search-msg-'), findsNothing);
      expect(_keyPrefix('search-ch-'), findsNothing);
      for (final e in controller.library) {
        expect(byKey('search-lib-${e.id}'), findsOneWidget, reason: e.id);
      }

      // No match → empty state.
      await tester.enterText(byKey('global-search-input'), 'zzz-no-match');
      await pumpFrames(tester, frames: 2);
      expect(_keyPrefix('search-lib-'), findsNothing);
      expect(find.textContaining('未找到与「zzz-no-match」匹配的内容'), findsOneWidget);
      expect(tester.takeException(), isNull);
      await disposeApp(tester, controller);
    });

    testWidgets('AccountScreen shows the enterprise Fail-Closed banner and reconnects', (tester) async {
      useViewport(tester, logical: kTallViewport);
      final controller = makeController(enterprise: true);
      await pumpRoute(tester, controller, AppRoutes.account);

      expect(byKey('enterprise-fail-closed-banner'), findsNothing);
      final simulateRow = find.ancestor(of: find.text('模拟企业 Hub 断连（Fail-Closed）'), matching: find.byType(GroupedRow));
      await tapAndPump(tester, _toggleIn(simulateRow));
      expect(controller.enterpriseFailClosed, isTrue);
      expect(byKey('enterprise-fail-closed-banner'), findsOneWidget);
      expect(find.text('企业 Hub 已断开（Fail-Closed 保护中）'), findsOneWidget);

      await tapAndPump(tester, find.text('重新连接企业 Hub'));
      expect(controller.enterpriseFailClosed, isFalse);
      expect(byKey('enterprise-fail-closed-banner'), findsNothing);

      // Personal spaces never show the enterprise banner.
      controller.switchSpace('space-personal');
      controller.setEnterpriseFailClosed(true);
      await pumpFrames(tester, frames: 3);
      expect(controller.enterpriseFailClosed, isFalse);
      expect(byKey('enterprise-fail-closed-banner'), findsNothing);
      expect(tester.takeException(), isNull);
      await disposeApp(tester, controller);
    });
  });
}
