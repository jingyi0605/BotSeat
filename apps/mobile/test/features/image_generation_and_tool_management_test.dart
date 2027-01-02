import 'package:botseat_mobile/features/settings/image_generation_screen.dart';
import 'package:botseat_mobile/features/settings/tool_management_screen.dart';
import 'package:botseat_mobile/router/app_routes.dart';
import 'package:flutter/widgets.dart';
import 'package:flutter_test/flutter_test.dart';

import '../support/app_harness.dart';

class _FakeImageGenerationGateway implements ImageGenerationGateway {
  _FakeImageGenerationGateway(this.stored);

  Map<String, dynamic> stored;
  final List<Map<String, Object?>> saveCalls = <Map<String, Object?>>[];
  final List<Map<String, Object?>> testCalls = <Map<String, Object?>>[];

  @override
  Future<Map<String, dynamic>?> fetchSettings() async => Map<String, dynamic>.from(stored);

  @override
  Future<Map<String, dynamic>?> saveSettings({
    required bool enabled,
    Map<String, Object?>? model,
    Map<String, Object?>? editModel,
    int? maxCallsPerTurn,
  }) async {
    saveCalls.add(<String, Object?>{
      'enabled': enabled,
      'model': model,
      'editModel': editModel,
      'maxCallsPerTurn': maxCallsPerTurn,
    });
    stored = <String, dynamic>{
      ...stored,
      'enabled': enabled,
      'model': model,
      'editModel': model != null ? editModel : null,
      'effectiveEditModel': model != null ? (editModel ?? model) : null,
      'maxCallsPerTurn': maxCallsPerTurn,
    };
    return Map<String, dynamic>.from(stored);
  }

  int fetchModelsCallCount = 0;

  @override
  Future<List<Map<String, dynamic>>> fetchModels(String providerId) async {
    fetchModelsCallCount++;
    if (providerId == 'openai-3425') {
      return <Map<String, dynamic>>[
        <String, dynamic>{
          'id': 'qwen-image-21/qwen-image-2.1-turbo',
          'name': 'qwen-image-21/qwen-image-2.1-turbo',
          'textToImage': true,
          'editing': true,
          'likelyImage': true,
        },
        <String, dynamic>{
          'id': 'doubao-seedream-3-0-t2i',
          'name': 'doubao-seedream-3-0-t2i',
          'textToImage': true,
          'editing': true,
          'likelyImage': true,
        },
        <String, dynamic>{
          'id': 'gpt-4o',
          'name': 'gpt-4o',
          'textToImage': true,
          'editing': true,
          'likelyImage': false,
        },
      ];
    }
    if (providerId == 'openrouter') {
      return <Map<String, dynamic>>[
        <String, dynamic>{
          'id': 'black-forest-labs/flux.2-pro',
          'name': 'FLUX.2 Pro',
          'textToImage': true,
          'editing': true,
          'likelyImage': true,
        },
        <String, dynamic>{
          'id': 'openai/gpt-image-1',
          'name': 'GPT Image 1',
          'textToImage': true,
          'editing': true,
          'likelyImage': true,
        },
      ];
    }
    return <Map<String, dynamic>>[
      <String, dynamic>{
        'id': 'gpt-image-1',
        'name': 'GPT Image 1',
        'textToImage': true,
        'editing': true,
        'likelyImage': true,
      },
    ];
  }

  @override
  Future<Map<String, dynamic>?> testModel({
    required String providerId,
    required String modelId,
    required String mode,
  }) async {
    testCalls.add(<String, Object?>{'providerId': providerId, 'modelId': modelId, 'mode': mode});
    return <String, dynamic>{'ok': true, 'durationMs': 380, 'message': 'OK'};
  }
}

class _FakeToolManagementGateway implements ToolManagementGateway {
  _FakeToolManagementGateway({
    required this.webView,
    required this.taskConfig,
    required this.builtinTools,
    required this.pluginCatalog,
  });

  Map<String, dynamic> webView;
  Map<String, dynamic> taskConfig;
  List<Map<String, dynamic>> builtinTools;
  Map<String, dynamic> pluginCatalog;

  final List<Map<String, Object?>> webPatchCalls = <Map<String, Object?>>[];
  final List<Map<String, Object?>> webCheckCalls = <Map<String, Object?>>[];
  final List<Map<String, Object?>> taskPatchCalls = <Map<String, Object?>>[];
  final List<Map<String, Object?>> pluginPolicyCalls = <Map<String, Object?>>[];
  final List<Map<String, Object?>> pluginBatchPolicyCalls = <Map<String, Object?>>[];
  int resetCalls = 0;

  @override
  Future<Map<String, dynamic>?> fetchWebProviders() async => Map<String, dynamic>.from(webView);

  @override
  Future<Map<String, dynamic>?> patchWebProviders({
    Map<String, Object?>? search,
    Map<String, Object?>? fetch,
    List<Map<String, Object?>>? keys,
  }) async {
    webPatchCalls.add(<String, Object?>{
      if (search != null) 'search': search,
      if (fetch != null) 'fetch': fetch,
      if (keys != null) 'keys': keys,
    });
    if (search != null) webView['search'] = search;
    if (fetch != null) webView['fetch'] = fetch;
    return Map<String, dynamic>.from(webView);
  }

  @override
  Future<Map<String, dynamic>?> checkWebProvider({required String tool, required String provider}) async {
    webCheckCalls.add(<String, Object?>{'tool': tool, 'provider': provider});
    final listKey = tool == 'search' ? 'searchProviders' : 'fetchProviders';
    final list = (webView[listKey] as List).map((e) => Map<String, dynamic>.from(e as Map)).toList();
    for (final item in list) {
      if (item['provider'] == provider) {
        item['check'] = <String, dynamic>{'status': 'passed', 'message': 'Returned 4 results'};
      }
    }
    webView[listKey] = list;
    return Map<String, dynamic>.from(webView);
  }

  @override
  Future<Map<String, dynamic>?> fetchTaskSettings() async => Map<String, dynamic>.from(taskConfig);

  @override
  Future<List<Map<String, dynamic>>> fetchBuiltinTools() async =>
      builtinTools.map((e) => Map<String, dynamic>.from(e)).toList();

  @override
  Future<Map<String, dynamic>?> patchTaskSettings(Map<String, Object?> config) async {
    taskPatchCalls.add(Map<String, Object?>.from(config));
    taskConfig = Map<String, dynamic>.from(config);
    return Map<String, dynamic>.from(taskConfig);
  }

  @override
  Future<Map<String, dynamic>?> fetchPluginToolCatalog() async => Map<String, dynamic>.from(pluginCatalog);

  @override
  Future<Map<String, dynamic>?> updatePluginToolPolicy({
    required String toolId,
    String? approval,
    String? catalogMode,
  }) async {
    pluginPolicyCalls.add(<String, Object?>{
      'toolId': toolId,
      if (approval != null) 'approval': approval,
      if (catalogMode != null) 'catalogMode': catalogMode,
    });
    final tools = (pluginCatalog['tools'] as List).map((e) => Map<String, dynamic>.from(e as Map)).toList();
    for (final t in tools) {
      if (t['name'] == toolId) {
        if (approval != null) {
          t['approval'] = approval;
          t['approvalCustomized'] = true;
        }
        if (catalogMode != null) {
          t['catalogMode'] = catalogMode;
          t['catalogModeCustomized'] = true;
        }
      }
    }
    pluginCatalog['tools'] = tools;
    return Map<String, dynamic>.from(pluginCatalog);
  }

  @override
  Future<Map<String, dynamic>?> updatePluginToolPoliciesBatch({
    required List<String> toolIds,
    String? approval,
    String? catalogMode,
  }) async {
    pluginBatchPolicyCalls.add(<String, Object?>{
      'toolIds': List<String>.from(toolIds),
      if (approval != null) 'approval': approval,
      if (catalogMode != null) 'catalogMode': catalogMode,
    });
    final wanted = toolIds.toSet();
    final tools = (pluginCatalog['tools'] as List).map((e) => Map<String, dynamic>.from(e as Map)).toList();
    for (final t in tools) {
      if (wanted.contains(t['name'])) {
        if (approval != null) {
          t['approval'] = approval;
          t['approvalCustomized'] = true;
        }
        if (catalogMode != null) {
          t['catalogMode'] = catalogMode;
          t['catalogModeCustomized'] = catalogMode != 'auto';
        }
      }
    }
    pluginCatalog['tools'] = tools;
    return Map<String, dynamic>.from(pluginCatalog);
  }

  @override
  Future<Map<String, dynamic>?> resetPluginToolPolicies() async {
    resetCalls++;
    final tools = (pluginCatalog['tools'] as List).map((e) => Map<String, dynamic>.from(e as Map)).toList();
    for (final t in tools) {
      t['approval'] = t['access'] == 'read' ? 'allow' : 'ask';
      t['catalogMode'] = 'auto';
      t['approvalCustomized'] = false;
      t['catalogModeCustomized'] = false;
    }
    pluginCatalog['tools'] = tools;
    return Map<String, dynamic>.from(pluginCatalog);
  }
}

void main() {
  group('SettingsScreen routes for Image Generation & Tool Management', () {
    testWidgets('navigates from Settings to ImageGenerationScreen and ToolManagementScreen', (tester) async {
      useViewport(tester, logical: kTallViewport);
      final controller = makeController();
      await pumpRoute(tester, controller, AppRoutes.settings);

      expect(byKey('settings-image-gen'), findsOneWidget);
      expect(byKey('settings-tools'), findsOneWidget);
      expect(byKey('settings-web-search'), findsNothing);
      expect(find.text('工具管理'), findsOneWidget);

      await tapAndPump(tester, byKey('settings-image-gen'), frames: 12);
      expect(byKey('image-generation-screen'), findsOneWidget);

      await tapAndPump(tester, byKey('shell-back'), frames: 12);
      expect(byKey('settings-screen'), findsOneWidget);

      await tapAndPump(tester, byKey('settings-tools'), frames: 12);
      expect(byKey('tool-management-screen'), findsOneWidget);

      await disposeApp(tester, controller);
    });
  });

  group('ImageGenerationScreen', () {
    testWidgets(
      'auto-discovers OpenAI-compatible models, picks gen/edit models from list, saves, tests, disables, and reloads',
      (tester) async {
        useViewport(tester, logical: kTallViewport);
        final controller = makeController();
        final gw = _FakeImageGenerationGateway(<String, dynamic>{
          'enterpriseManaged': false,
          'enabled': false,
          'model': null,
          'editModel': null,
          'maxCallsPerTurn': null,
          'providers': <Map<String, dynamic>>[
            <String, dynamic>{
              'id': 'openai-3425',
              'displayName': 'OpenAI Compatible',
              'apiFormat': 'openai-completions',
            },
            <String, dynamic>{'id': 'openrouter', 'displayName': 'OpenRouter', 'apiFormat': 'openai-completions'},
          ],
        });

        await pumpScreen(tester, controller, ImageGenerationScreen(gateway: gw));
        expect(byKey('image-generation-screen'), findsOneWidget);
        // Automatically discovered models for the initial provider
        expect(gw.fetchModelsCallCount, 1);

        // Enable toggle on
        await tapAndPump(tester, byKey('image-gen-enabled-toggle'), frames: 4);

        // Pick discovered OpenAI-compatible model from the searchable picker sheet
        await tapAndPump(tester, byKey('image-gen-model-row'), frames: 8);
        expect(find.text('推荐生图模型'), findsOneWidget);
        expect(find.text('该服务商的全部模型'), findsOneWidget);
        await tapAndPump(tester, byKey('image-gen-model-option-qwen-image-21/qwen-image-2.1-turbo'), frames: 8);

        // Refresh button re-fetches models
        await tapAndPump(tester, byKey('image-gen-refresh-models'), frames: 6);
        expect(gw.fetchModelsCallCount, 2);

        // Enable separate edit model and pick from discovered list (no manual typing)
        await tapAndPump(tester, byKey('image-gen-separate-edit-toggle'), frames: 6);
        await tapAndPump(tester, byKey('image-gen-edit-model-row'), frames: 8);
        await tapAndPump(tester, byKey('image-gen-model-option-doubao-seedream-3-0-t2i'), frames: 8);

        await tester.enterText(
          find.descendant(of: byKey('image-gen-max-calls-input'), matching: find.byType(EditableText)),
          '5',
        );
        await pumpFrames(tester, frames: 4);

        await tester.ensureVisible(byKey('image-gen-save-btn'));
        await tapAndPump(tester, byKey('image-gen-save-btn'), frames: 8);

        expect(gw.saveCalls, hasLength(1));
        expect(gw.saveCalls.first['enabled'], isTrue);
        expect(gw.saveCalls.first['model'], <String, Object?>{
          'providerId': 'openai-3425',
          'modelId': 'qwen-image-21/qwen-image-2.1-turbo',
        });
        expect(gw.saveCalls.first['editModel'], <String, Object?>{
          'providerId': 'openai-3425',
          'modelId': 'doubao-seedream-3-0-t2i',
        });
        expect(gw.saveCalls.first['maxCallsPerTurn'], 5);

        // Test edit model
        await tester.ensureVisible(byKey('image-gen-test-edit-btn'));
        await tapAndPump(tester, byKey('image-gen-test-edit-btn'), frames: 8);
        expect(gw.testCalls, hasLength(1));
        expect(gw.testCalls.first, <String, Object?>{
          'providerId': 'openai-3425',
          'modelId': 'doubao-seedream-3-0-t2i',
          'mode': 'edit',
        });
        expect(byKey('image-gen-feedback'), findsOneWidget);

        // Disable toggle -> persists enabled: false while preserving model/editModel
        await tester.ensureVisible(byKey('image-gen-enabled-toggle'));
        await tapAndPump(tester, byKey('image-gen-enabled-toggle'), frames: 8);
        expect(gw.saveCalls, hasLength(2));
        expect(gw.saveCalls.last['enabled'], isFalse);
        expect(gw.saveCalls.last['model'], <String, Object?>{
          'providerId': 'openai-3425',
          'modelId': 'qwen-image-21/qwen-image-2.1-turbo',
        });

        // Reload by mounting a fresh screen against the same gateway
        await pumpScreen(
          tester,
          controller,
          ImageGenerationScreen(key: const ValueKey<String>('reloaded'), gateway: gw),
        );
        expect(find.text('OpenAI Compatible'), findsWidgets);
        expect(find.text('qwen-image-21/qwen-image-2.1-turbo'), findsOneWidget);
        expect(find.text('doubao-seedream-3-0-t2i'), findsOneWidget);
        expect(find.text('已关闭'), findsOneWidget);

        await disposeApp(tester, controller);
      },
    );

    testWidgets('supports secondary custom model ID option when needed', (tester) async {
      useViewport(tester, logical: kTallViewport);
      final controller = makeController();
      final gw = _FakeImageGenerationGateway(<String, dynamic>{
        'enterpriseManaged': false,
        'enabled': true,
        'model': null,
        'editModel': null,
        'maxCallsPerTurn': null,
        'providers': <Map<String, dynamic>>[
          <String, dynamic>{'id': 'openai-3425', 'displayName': 'OpenAI Compatible', 'apiFormat': 'openai-completions'},
        ],
      });

      await pumpScreen(tester, controller, ImageGenerationScreen(gateway: gw));
      await tapAndPump(tester, byKey('image-gen-model-row'), frames: 8);
      await tapAndPump(tester, byKey('image-gen-custom-model-option'), frames: 8);

      expect(byKey('image-gen-model-input'), findsOneWidget);
      await tester.enterText(
        find.descendant(of: byKey('image-gen-model-input'), matching: find.byType(EditableText)),
        'custom-image-model-v1',
      );
      await pumpFrames(tester, frames: 4);
      await tester.ensureVisible(byKey('image-gen-save-btn'));
      await tapAndPump(tester, byKey('image-gen-save-btn'), frames: 8);

      expect(gw.saveCalls, hasLength(1));
      expect(gw.saveCalls.first['model'], <String, Object?>{
        'providerId': 'openai-3425',
        'modelId': 'custom-image-model-v1',
      });

      await disposeApp(tester, controller);
    });

    testWidgets('hides image generation editor in enterprise space', (tester) async {
      useViewport(tester, logical: kTallViewport);
      final controller = makeController()..switchSpace(kEnterpriseSpaceId);
      await pumpScreen(tester, controller, const ImageGenerationScreen());
      expect(byKey('image-gen-blocked'), findsOneWidget);
      await disposeApp(tester, controller);
    });
  });

  group('ToolManagementScreen', () {
    _FakeToolManagementGateway makeGateway() => _FakeToolManagementGateway(
          webView: <String, dynamic>{
            'search': <String, dynamic>{
              'strategy': 'failover',
              'providers': <String>['brave'],
              'cursor': 0,
            },
            'fetch': <String, dynamic>{
              'strategy': 'failover',
              'providers': <String>['builtin'],
              'cursor': 0,
            },
            'searchProviders': <Map<String, dynamic>>[
              <String, dynamic>{'provider': 'brave', 'hasApiKey': true, 'check': null},
              <String, dynamic>{'provider': 'exa', 'hasApiKey': false, 'check': null},
            ],
            'fetchProviders': <Map<String, dynamic>>[
              <String, dynamic>{'provider': 'builtin', 'hasApiKey': false, 'check': null},
              <String, dynamic>{'provider': 'firecrawl', 'hasApiKey': false, 'check': null},
            ],
          },
          taskConfig: <String, dynamic>{
            'executorProfiles': <Map<String, dynamic>>[
              <String, dynamic>{
                'name': 'quick',
                'description': 'Fast tasks',
                'providerId': 'openai',
                'modelId': 'gpt-5-mini',
                'reasoning': 'medium',
              },
            ],
            'defaultExecutorProfile': 'quick',
            'graphicalAvailable': true,
            'disabledToolIdentifiers': <String>[],
          },
          builtinTools: <Map<String, dynamic>>[
            <String, dynamic>{
              'name': 'Shell',
              'identifier': 'SHELL',
              'description': 'Run terminal commands in the sandbox.',
              'group': 'files',
              'enterpriseOnly': false,
            },
            <String, dynamic>{
              'name': 'WebSearch',
              'identifier': 'WEBSEARCH',
              'description': 'Search public web information.',
              'group': 'web',
              'enterpriseOnly': false,
            },
          ],
          pluginCatalog: <String, dynamic>{
            'lazyThreshold': 20,
            'tools': <Map<String, dynamic>>[
              <String, dynamic>{
                'name': 'github:create_issue',
                'source': 'MCP',
                'access': 'write',
                'catalogMode': 'auto',
                'approval': 'ask',
                'pluginKey': 'github',
                'toolName': 'create_issue',
                'pluginName': <String, dynamic>{'en': 'GitHub', 'zhCn': 'GitHub'},
                'title': <String, dynamic>{'en': 'Create issue', 'zhCn': '创建议题'},
                'summary': <String, dynamic>{'en': 'Create a GitHub issue.', 'zhCn': '创建一条 GitHub 议题。'},
                'risk': 'write',
                'approvalCustomized': false,
                'catalogModeCustomized': false,
              },
            ],
          },
        );

    testWidgets('edits web search providers and checks connectivity in Tool Providers tab', (tester) async {
      useViewport(tester, logical: kTallViewport);
      final controller = makeController();
      final gw = makeGateway();

      await pumpScreen(tester, controller, ToolManagementScreen(gateway: gw));
      expect(byKey('tools-subtab-seg'), findsOneWidget);
      expect(byKey('tools-provider-search-row'), findsOneWidget);
      expect(byKey('tools-provider-fetch-row'), findsOneWidget);

      await tapAndPump(tester, byKey('tools-provider-search-row'), frames: 8);
      expect(byKey('tools-provider-strategy-seg'), findsOneWidget);

      // Enable Exa and enter API key
      await tapAndPump(tester, byKey('tools-web-toggle-exa'), frames: 4);
      await tester.enterText(
        find.descendant(of: byKey('tools-web-key-exa'), matching: find.byType(EditableText)),
        'exa-secret-123',
      );
      await pumpFrames(tester, frames: 4);

      // Check Brave connectivity
      await tapAndPump(tester, byKey('tools-web-check-brave'), frames: 8);
      expect(gw.webCheckCalls, hasLength(1));
      expect(gw.webCheckCalls.first, <String, Object?>{'tool': 'search', 'provider': 'brave'});
      expect(find.text('已验证'), findsOneWidget);

      // Save providers
      await tester.ensureVisible(byKey('tools-provider-save-btn'));
      await tapAndPump(tester, byKey('tools-provider-save-btn'), frames: 8);
      expect(gw.webPatchCalls, hasLength(1));
      expect(gw.webPatchCalls.first['search'], <String, Object?>{
        'strategy': 'failover',
        'providers': <String>['brave', 'exa'],
        'selected': 'brave',
      });
      expect(gw.webPatchCalls.first['keys'], <Map<String, Object?>>[
        <String, Object?>{'tool': 'search', 'provider': 'exa', 'apiKey': 'exa-secret-123'},
      ]);

      await disposeApp(tester, controller);
    });

    testWidgets('manages built-in permissions, plugin policies, and restores Smart mode', (tester) async {
      useViewport(tester, logical: kTallViewport);
      final controller = makeController();
      final gw = makeGateway();

      await pumpScreen(
        tester,
        controller,
        ToolManagementScreen(initialSubTab: ToolManagementSubTab.permissions, gateway: gw),
      );

      // Starts in smart mode when nothing is customized
      expect(byKey('tools-smart-summary'), findsOneWidget);

      // Switch to Custom mode
      await tapAndPump(tester, find.text('自定义'), frames: 8);
      expect(byKey('tools-graphical-toggle'), findsOneWidget);

      // Expand Files & commands group and disable Shell
      await tapAndPump(tester, byKey('builtin-group-expand-files'), frames: 6);
      await tester.ensureVisible(byKey('builtin-tool-toggle-Shell'));
      await tapAndPump(tester, byKey('builtin-tool-toggle-Shell'), frames: 8);

      expect(gw.taskPatchCalls, hasLength(1));
      expect(gw.taskPatchCalls.first['disabledToolIdentifiers'], <String>['SHELL']);
      expect(gw.taskPatchCalls.first['defaultExecutorProfile'], 'quick');
      expect((gw.taskPatchCalls.first['executorProfiles'] as List), hasLength(1));

      // Expand GitHub plugin group and set Create issue to Block
      await tester.ensureVisible(byKey('plugin-group-expand-github'));
      await tapAndPump(tester, byKey('plugin-group-expand-github'), frames: 6);
      final blockLabel = find.descendant(of: byKey('plugin-approval-github:create_issue'), matching: find.text('禁止'));
      await tester.ensureVisible(blockLabel);
      await tapAndPump(tester, blockLabel, frames: 8);
      expect(gw.pluginPolicyCalls, hasLength(1));
      expect(gw.pluginPolicyCalls.first, <String, Object?>{'toolId': 'github:create_issue', 'approval': 'block'});

      // Switch back to Smart mode and confirm reset
      await tester.ensureVisible(byKey('tools-mode-seg'));
      await tapAndPump(tester, find.descendant(of: byKey('tools-mode-seg'), matching: find.text('智能')), frames: 8);
      await tapAndPump(tester, find.text('恢复智能模式'), frames: 8);
      expect(gw.taskPatchCalls, hasLength(2));
      expect(gw.taskPatchCalls.last['disabledToolIdentifiers'], isEmpty);
      expect(gw.resetCalls, 1);

      await disposeApp(tester, controller);
    });

    testWidgets('enterprise space hides Tool Providers tab and shows read-only plugin tools', (tester) async {
      useViewport(tester, logical: kTallViewport);
      final controller = makeController()..switchSpace(kEnterpriseSpaceId);
      final gw = makeGateway();

      await pumpScreen(tester, controller, ToolManagementScreen(gateway: gw));
      expect(byKey('tools-subtab-seg'), findsNothing);
      expect(byKey('tools-graphical-toggle'), findsOneWidget);
      expect(byKey('tools-batch-plugin'), findsNothing);
      expect(find.text('只读'), findsWidgets);

      await disposeApp(tester, controller);
    });

    testWidgets('batch-edits matched plugin and built-in permissions from search results', (tester) async {
      useViewport(tester, logical: kTallViewport);
      final controller = makeController();
      final gw = makeGateway();
      gw.pluginCatalog['tools'] = <Map<String, dynamic>>[
        ...(gw.pluginCatalog['tools'] as List).cast<Map<String, dynamic>>(),
        <String, dynamic>{
          'name': 'notion:search',
          'source': 'MCP',
          'access': 'read',
          'catalogMode': 'auto',
          'approval': 'allow',
          'pluginKey': 'notion',
          'toolName': 'search',
          'pluginName': <String, dynamic>{'en': 'Notion', 'zhCn': 'Notion 知识库'},
          'title': <String, dynamic>{'en': 'Notion search', 'zhCn': 'Notion 搜索'},
          'summary': <String, dynamic>{'en': 'Search Notion.', 'zhCn': '搜索 Notion。'},
          'risk': 'read',
          'approvalCustomized': false,
          'catalogModeCustomized': false,
        },
        <String, dynamic>{
          'name': 'notion:create_page',
          'source': 'MCP',
          'access': 'write',
          'catalogMode': 'auto',
          'approval': 'ask',
          'pluginKey': 'notion',
          'toolName': 'create_page',
          'pluginName': <String, dynamic>{'en': 'Notion', 'zhCn': 'Notion 知识库'},
          'title': <String, dynamic>{'en': 'Notion create page', 'zhCn': 'Notion 创建页面'},
          'summary': <String, dynamic>{'en': 'Create page.', 'zhCn': '创建页面。'},
          'risk': 'write',
          'approvalCustomized': false,
          'catalogModeCustomized': false,
        },
      ];

      await pumpScreen(
        tester,
        controller,
        ToolManagementScreen(initialSubTab: ToolManagementSubTab.permissions, gateway: gw),
      );
      await tapAndPump(tester, find.text('自定义'), frames: 8);

      // Search "notion" and batch allow all matching plugin tools
      await tester.enterText(
        find.descendant(of: byKey('tools-perm-search'), matching: find.byType(EditableText)),
        'notion',
      );
      await pumpFrames(tester, frames: 6);
      expect(byKey('tools-batch-bar'), findsOneWidget);
      expect(byKey('tools-batch-plugin-allow'), findsOneWidget);
      await tapAndPump(tester, byKey('tools-batch-plugin-allow'), frames: 8);
      expect(gw.pluginBatchPolicyCalls, hasLength(1));
      expect(gw.pluginBatchPolicyCalls.first, <String, Object?>{
        'toolIds': <String>['notion:search', 'notion:create_page'],
        'approval': 'allow',
      });

      // Turn on "Show loading mode" and batch-set loading mode for matched plugin tools
      await tester.ensureVisible(byKey('tools-show-loading-toggle'));
      await tapAndPump(tester, byKey('tools-show-loading-toggle'), frames: 6);
      await tester.ensureVisible(byKey('tools-batch-plugin-mode-lazy'));
      await tapAndPump(tester, byKey('tools-batch-plugin-mode-lazy'), frames: 8);
      expect(gw.pluginBatchPolicyCalls, hasLength(2));
      expect(gw.pluginBatchPolicyCalls.last, <String, Object?>{
        'toolIds': <String>['notion:search', 'notion:create_page'],
        'catalogMode': 'lazy',
      });

      // Search built-in tool "Shell" and batch disable matched built-in tools
      await tester.ensureVisible(byKey('tools-perm-search'));
      await tester.enterText(
        find.descendant(of: byKey('tools-perm-search'), matching: find.byType(EditableText)),
        'Shell',
      );
      await pumpFrames(tester, frames: 6);
      await tapAndPump(tester, byKey('tools-batch-builtin-block'), frames: 8);
      expect(gw.taskPatchCalls, hasLength(1));
      expect(gw.taskPatchCalls.first['disabledToolIdentifiers'], <String>['SHELL']);

      await disposeApp(tester, controller);
    });

    testWidgets('collapsed external plugin cards match built-in group card height and support quick batch sheet', (
      tester,
    ) async {
      useViewport(tester, logical: kTallViewport);
      final controller = makeController();
      final gw = makeGateway();

      await pumpScreen(
        tester,
        controller,
        ToolManagementScreen(initialSubTab: ToolManagementSubTab.permissions, gateway: gw),
      );
      await tapAndPump(tester, find.text('自定义'), frames: 8);

      // Collapsed external plugin group should NOT render inline expanded batch rows
      expect(byKey('plugin-group-batch-github'), findsNothing);

      // Verify collapsed card dimensions match built-in tool group card
      final builtinSize = tester.getSize(byKey('builtin-group-files'));
      await tester.ensureVisible(byKey('plugin-group-github'));
      await pumpFrames(tester, frames: 4);
      final pluginSize = tester.getSize(byKey('plugin-group-github'));
      expect(pluginSize.width, closeTo(builtinSize.width, 0.5));
      expect(pluginSize.height, closeTo(builtinSize.height, 0.5));

      // Tapping the collapsed trailing policy pill opens quick batch sheet without expanding
      await tapAndPump(tester, byKey('plugin-group-policy-pill-github'), frames: 8);
      expect(byKey('plugin-group-sheet-approval-github'), findsOneWidget);
      await tapAndPump(tester, byKey('plugin-group-sheet-github-allow'), frames: 8);
      expect(gw.pluginBatchPolicyCalls, hasLength(1));
      expect(gw.pluginBatchPolicyCalls.first, <String, Object?>{
        'toolIds': <String>['github:create_issue'],
        'approval': 'allow',
      });

      await disposeApp(tester, controller);
    });
  });
}
