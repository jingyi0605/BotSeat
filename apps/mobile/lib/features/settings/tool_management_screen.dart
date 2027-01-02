import 'dart:async';

import 'package:botseat_mobile/design_system/design_system.dart';
import 'package:botseat_mobile/features/settings/builtin_tool_catalog.dart';
import 'package:botseat_mobile/features/settings/shell_kit.dart';
import 'package:botseat_mobile/l10n/app_strings.dart';
import 'package:botseat_mobile/live/live_backend_service.dart';
import 'package:botseat_mobile/state/app_state.dart';
import 'package:flutter/widgets.dart';

/// Top-level sub-tabs matching desktop `ToolManagementSection`.
enum ToolManagementSubTab { providers, permissions }

enum _PermissionViewMode { smart, custom }

/// Backend gateway for [ToolManagementScreen], injectable for widget tests.
abstract class ToolManagementGateway {
  Future<Map<String, dynamic>?> fetchWebProviders();

  Future<Map<String, dynamic>?> patchWebProviders({
    Map<String, Object?>? search,
    Map<String, Object?>? fetch,
    List<Map<String, Object?>>? keys,
  });

  Future<Map<String, dynamic>?> checkWebProvider({required String tool, required String provider});

  Future<Map<String, dynamic>?> fetchTaskSettings();

  Future<List<Map<String, dynamic>>> fetchBuiltinTools();

  Future<Map<String, dynamic>?> patchTaskSettings(Map<String, Object?> config);

  Future<Map<String, dynamic>?> fetchPluginToolCatalog();

  Future<Map<String, dynamic>?> updatePluginToolPolicy({required String toolId, String? approval, String? catalogMode});

  Future<Map<String, dynamic>?> updatePluginToolPoliciesBatch({
    required List<String> toolIds,
    String? approval,
    String? catalogMode,
  });

  Future<Map<String, dynamic>?> resetPluginToolPolicies();
}

class _LiveToolManagementGateway implements ToolManagementGateway {
  const _LiveToolManagementGateway(this._live);

  final LiveBackendService _live;

  @override
  Future<Map<String, dynamic>?> fetchWebProviders() => _live.fetchWebProviders();

  @override
  Future<Map<String, dynamic>?> patchWebProviders({
    Map<String, Object?>? search,
    Map<String, Object?>? fetch,
    List<Map<String, Object?>>? keys,
  }) =>
      _live.patchWebProviders(search: search, fetch: fetch, keys: keys);

  @override
  Future<Map<String, dynamic>?> checkWebProvider({required String tool, required String provider}) =>
      _live.checkWebProvider(tool: tool, provider: provider);

  @override
  Future<Map<String, dynamic>?> fetchTaskSettings() => _live.fetchTaskSettings();

  @override
  Future<List<Map<String, dynamic>>> fetchBuiltinTools() => _live.fetchBuiltinTools();

  @override
  Future<Map<String, dynamic>?> patchTaskSettings(Map<String, Object?> config) => _live.patchTaskSettings(config);

  @override
  Future<Map<String, dynamic>?> fetchPluginToolCatalog() => _live.fetchPluginToolCatalog();

  @override
  Future<Map<String, dynamic>?> updatePluginToolPolicy({
    required String toolId,
    String? approval,
    String? catalogMode,
  }) =>
      _live.updatePluginToolPolicy(toolId: toolId, approval: approval, catalogMode: catalogMode);

  @override
  Future<Map<String, dynamic>?> updatePluginToolPoliciesBatch({
    required List<String> toolIds,
    String? approval,
    String? catalogMode,
  }) =>
      _live.updatePluginToolPoliciesBatch(toolIds: toolIds, approval: approval, catalogMode: catalogMode);

  @override
  Future<Map<String, dynamic>?> resetPluginToolPolicies() => _live.resetPluginToolPolicies();
}

class _WebProviderMeta {
  const _WebProviderMeta(this.id, this.name, {required this.keyed});

  final String id;
  final String name;
  final bool keyed;
}

const Map<String, String> _kWebProviderLabels = <String, String>{
  'exa': 'Exa',
  'brave': 'Brave Search',
  'parallel': 'Parallel',
  'firecrawl': 'Firecrawl',
  'bing-serpapi': 'Bing (SerpAPI)',
  'perplexity': 'Perplexity',
  'deepseek': 'DeepSeek',
  'builtin': 'Built-in Fetch',
  'tavily': 'Tavily',
  'serper': 'Serper',
  'jina': 'Jina Reader',
};

const List<_WebProviderMeta> _kDefaultSearchProviders = <_WebProviderMeta>[
  _WebProviderMeta('exa', 'Exa', keyed: true),
  _WebProviderMeta('brave', 'Brave Search', keyed: true),
  _WebProviderMeta('parallel', 'Parallel', keyed: true),
  _WebProviderMeta('firecrawl', 'Firecrawl', keyed: true),
  _WebProviderMeta('bing-serpapi', 'Bing (SerpAPI)', keyed: true),
  _WebProviderMeta('perplexity', 'Perplexity', keyed: true),
  _WebProviderMeta('deepseek', 'DeepSeek', keyed: true),
];

const List<_WebProviderMeta> _kDefaultFetchProviders = <_WebProviderMeta>[
  _WebProviderMeta('builtin', 'Built-in Fetch', keyed: false),
  _WebProviderMeta('exa', 'Exa', keyed: true),
  _WebProviderMeta('parallel', 'Parallel', keyed: true),
  _WebProviderMeta('firecrawl', 'Firecrawl', keyed: true),
  _WebProviderMeta('deepseek', 'DeepSeek', keyed: true),
];

final RegExp _kToolIdRegex = RegExp(r'^[A-Z][A-Z0-9_]{0,63}$');
const int _kMaxDisabledTools = 500;

/// Tool management screen (`/settings/tools`), mirroring desktop `ToolManagementSection`:
/// - Personal space: "Tool providers" (Web search & Web fetch) + "Tools & permissions"
/// - Enterprise space: "Tools & permissions" only (built-in editable, plugin tools read-only)
class ToolManagementScreen extends StatefulWidget {
  const ToolManagementScreen({super.key, this.initialSubTab, this.gateway});

  final ToolManagementSubTab? initialSubTab;
  final ToolManagementGateway? gateway;

  @override
  State<ToolManagementScreen> createState() => _ToolManagementScreenState();
}

class _ToolManagementScreenState extends State<ToolManagementScreen> {
  ToolManagementSubTab _subTab = ToolManagementSubTab.providers;
  bool _initialized = false;

  // --- Tool Providers state ---
  Map<String, dynamic>? _webView;
  bool _loadingProviders = false;
  String? _providersError;
  String? _activeWebTool; // 'search' | 'fetch' | null
  String _draftStrategy = 'failover';
  List<String> _draftWebProviders = <String>[];
  final Map<String, TextEditingController> _keyControllers = <String, TextEditingController>{};
  String? _webBusy; // 'save' | 'check:<id>' | null
  String? _webFeedback;
  bool _webFeedbackOk = true;

  // --- Tools & Permissions state ---
  bool _tasksLoaded = false;
  bool _loadingPermissions = false;
  String? _tasksLoadError;
  Map<String, dynamic> _latestTaskConfig = <String, dynamic>{'executorProfiles': const <Object?>[]};
  bool _graphicalAvailable = true;
  List<String> _disabledToolIds = <String>[];
  List<BuiltinToolEntry> _builtinTools = const <BuiltinToolEntry>[];
  String _saveStatus = 'idle'; // 'idle' | 'saving' | 'saved' | 'error'
  String? _saveError;

  List<PluginToolPolicyEntry> _pluginTools = const <PluginToolPolicyEntry>[];
  int _lazyThreshold = 20;
  final Set<String> _pendingPluginTools = <String>{};
  String? _pluginError;

  _PermissionViewMode? _viewChoice;
  final TextEditingController _searchController = TextEditingController();
  final Set<String> _openGroups = <String>{};
  bool _showLoadingMode = false;
  bool _advancedOpen = false;
  final TextEditingController _customIdController = TextEditingController();
  String? _customIdError;

  ToolManagementGateway? _resolveGateway(AppController controller) {
    if (widget.gateway != null) return widget.gateway;
    final live = LiveBackendService.maybeOf(controller);
    if (controller.isLive && live != null) return _LiveToolManagementGateway(live);
    return null;
  }

  @override
  void didChangeDependencies() {
    super.didChangeDependencies();
    if (_initialized) return;
    _initialized = true;
    final controller = AppScope.of(context);
    final isEnterprise = controller.isEnterprise;
    _subTab =
        isEnterprise ? ToolManagementSubTab.permissions : (widget.initialSubTab ?? ToolManagementSubTab.providers);

    final gw = _resolveGateway(controller);
    if (gw != null) {
      unawaited(_loadAll(gw, isEnterprise: isEnterprise));
    } else {
      _loadPreviewDefaults();
    }
  }

  @override
  void dispose() {
    for (final c in _keyControllers.values) {
      c.dispose();
    }
    _searchController.dispose();
    _customIdController.dispose();
    super.dispose();
  }

  void _loadPreviewDefaults() {
    _webView = <String, dynamic>{
      'search': <String, dynamic>{
        'strategy': 'failover',
        'providers': <String>['brave', 'exa'],
        'cursor': 0,
      },
      'fetch': <String, dynamic>{
        'strategy': 'failover',
        'providers': <String>['builtin'],
        'cursor': 0,
      },
      'searchProviders': <Map<String, dynamic>>[
        <String, dynamic>{
          'provider': 'brave',
          'hasApiKey': true,
          'check': <String, dynamic>{'status': 'passed', 'message': 'Returned 5 results'},
        },
        <String, dynamic>{'provider': 'exa', 'hasApiKey': true, 'check': null},
        <String, dynamic>{'provider': 'parallel', 'hasApiKey': false, 'check': null},
        <String, dynamic>{'provider': 'firecrawl', 'hasApiKey': false, 'check': null},
      ],
      'fetchProviders': <Map<String, dynamic>>[
        <String, dynamic>{'provider': 'builtin', 'hasApiKey': false, 'check': null},
        <String, dynamic>{'provider': 'exa', 'hasApiKey': true, 'check': null},
        <String, dynamic>{'provider': 'firecrawl', 'hasApiKey': false, 'check': null},
      ],
    };
    _tasksLoaded = true;
    _graphicalAvailable = true;
    _disabledToolIds = <String>[];
    _builtinTools = const <BuiltinToolEntry>[
      BuiltinToolEntry(name: 'Shell', group: 'files', identifier: 'SHELL', description: 'Run terminal commands.'),
      BuiltinToolEntry(
          name: 'WebSearch', group: 'web', identifier: 'WEBSEARCH', description: 'Search public web info.'),
      BuiltinToolEntry(name: 'WebFetch', group: 'web', identifier: 'WEBFETCH', description: 'Fetch web page content.'),
    ];
    _pluginTools = const <PluginToolPolicyEntry>[
      PluginToolPolicyEntry(
        name: 'github:list_issues',
        source: 'MCP',
        access: 'read',
        catalogMode: 'auto',
        approval: 'allow',
        pluginKey: 'github',
        toolName: 'list_issues',
        pluginNameEn: 'GitHub',
        pluginNameZh: 'GitHub',
        titleEn: 'List issues',
        titleZh: '列出议题',
        summaryEn: 'List repository issues.',
        summaryZh: '列出仓库中的议题。',
        risk: 'read',
        approvalCustomized: false,
        catalogModeCustomized: false,
      ),
      PluginToolPolicyEntry(
        name: 'github:create_issue',
        source: 'MCP',
        access: 'write',
        catalogMode: 'auto',
        approval: 'ask',
        pluginKey: 'github',
        toolName: 'create_issue',
        pluginNameEn: 'GitHub',
        pluginNameZh: 'GitHub',
        titleEn: 'Create issue',
        titleZh: '创建议题',
        summaryEn: 'Open a new GitHub issue.',
        summaryZh: '在仓库中新建一条议题。',
        risk: 'write',
        approvalCustomized: false,
        catalogModeCustomized: false,
      ),
    ];
  }

  Future<void> _loadAll(ToolManagementGateway gw, {required bool isEnterprise}) async {
    setState(() {
      _loadingProviders = !isEnterprise;
      _loadingPermissions = true;
      _providersError = null;
      _tasksLoadError = null;
    });

    Future<void> loadWeb() async {
      if (isEnterprise) return;
      try {
        final view = await gw.fetchWebProviders();
        if (!mounted) return;
        setState(() {
          _webView = view;
          _loadingProviders = false;
        });
      } catch (err) {
        if (!mounted) return;
        setState(() {
          _loadingProviders = false;
          _providersError = FfiSignInDelegate.formatMobileError(err);
        });
      }
    }

    Future<void> loadTasks() async {
      try {
        final cfg = await gw.fetchTaskSettings();
        if (!mounted) return;
        setState(() {
          if (cfg != null) _applyTaskConfig(cfg);
          _tasksLoaded = true;
        });
      } catch (err) {
        if (!mounted) return;
        setState(() => _tasksLoadError = FfiSignInDelegate.formatMobileError(err));
      }
    }

    Future<void> loadBuiltinTools() async {
      try {
        final raw = await gw.fetchBuiltinTools();
        if (!mounted) return;
        setState(() {
          _builtinTools = raw.map(BuiltinToolEntry.fromJson).where((t) => t.name.isNotEmpty).toList(growable: false);
        });
      } catch (_) {
        // Advanced block-by-ID remains usable even if catalog fetch fails.
      }
    }

    Future<void> loadPlugins() async {
      try {
        final snap = await gw.fetchPluginToolCatalog();
        if (!mounted) return;
        if (snap != null) {
          setState(() => _applyPluginCatalog(snap));
        }
      } catch (_) {
        // Plugin catalog is optional when no plugins are installed or server is busy.
      }
    }

    await Future.wait<void>(<Future<void>>[loadWeb(), loadTasks(), loadBuiltinTools(), loadPlugins()]);
    if (mounted) {
      setState(() => _loadingPermissions = false);
    }
  }

  void _applyTaskConfig(Map<String, dynamic> cfg) {
    _latestTaskConfig = Map<String, dynamic>.from(cfg);
    _graphicalAvailable = cfg['graphicalAvailable'] != false;
    final rawIds = cfg['disabledToolIdentifiers'];
    _disabledToolIds =
        rawIds is List ? rawIds.map((e) => e.toString()).where((s) => s.isNotEmpty).toList() : <String>[];
  }

  void _applyPluginCatalog(Map<String, dynamic> snap) {
    final threshold = snap['lazyThreshold'];
    if (threshold is num) _lazyThreshold = threshold.toInt();
    final rawTools = snap['tools'];
    if (rawTools is List) {
      _pluginTools = rawTools
          .whereType<Map>()
          .map(PluginToolPolicyEntry.fromJson)
          .where((t) => t.name.isNotEmpty)
          .toList(growable: false);
    }
  }

  // ---- Web providers helpers ----

  List<Map<String, dynamic>> _webStatusList(String tool) {
    final key = tool == 'search' ? 'searchProviders' : 'fetchProviders';
    final raw = _webView?[key];
    if (raw is! List) return const <Map<String, dynamic>>[];
    return raw.whereType<Map>().map((e) => Map<String, dynamic>.from(e)).toList(growable: false);
  }

  Map<String, dynamic>? _webStatusFor(String tool, String id) {
    for (final item in _webStatusList(tool)) {
      final itemId = (item['provider'] ?? item['id'] ?? '').toString();
      if (itemId == id) return item;
    }
    return null;
  }

  bool _webHasKey(Map<String, dynamic>? status) {
    if (status == null) return false;
    return status['hasApiKey'] == true || status['secretSaved'] == true;
  }

  List<_WebProviderMeta> _catalogFor(String tool) {
    final defaults = tool == 'search' ? _kDefaultSearchProviders : _kDefaultFetchProviders;
    final serverStatuses = _webStatusList(tool);
    final ids = <String>[];
    final seen = <String>{};
    for (final s in serverStatuses) {
      final id = (s['provider'] ?? s['id'] ?? '').toString();
      if (id.isNotEmpty && seen.add(id)) ids.add(id);
    }
    if (ids.isEmpty) {
      for (final d in defaults) {
        if (seen.add(d.id)) ids.add(d.id);
      }
    }
    for (final activeId in _draftWebProviders) {
      if (activeId.isNotEmpty && seen.add(activeId)) ids.add(activeId);
    }
    return ids
        .map((id) => _WebProviderMeta(id, _kWebProviderLabels[id] ?? id, keyed: !(tool == 'fetch' && id == 'builtin')))
        .toList(growable: false);
  }

  TextEditingController _keyControllerFor(String tool, String id) {
    final k = '$tool:$id';
    return _keyControllers.putIfAbsent(k, TextEditingController.new);
  }

  void _openWebToolEditor(String tool) {
    final section = _webView?[tool] is Map ? _webView![tool] as Map : const <dynamic, dynamic>{};
    final providers = (section['providers'] as List? ?? const <dynamic>[])
        .map((e) => e.toString())
        .where((s) => s.isNotEmpty)
        .toList();
    final strat = (section['strategy'] ?? 'failover').toString();
    for (final c in _keyControllers.values) {
      c.clear();
    }
    setState(() {
      _activeWebTool = tool;
      _draftWebProviders = providers;
      _draftStrategy = strat == 'round_robin' ? 'round_robin' : 'failover';
      _webFeedback = null;
      _providersError = null;
    });
  }

  Future<void> _saveWebProviders() async {
    final tool = _activeWebTool;
    if (tool == null || _webBusy != null) return;
    final controller = AppScope.read(context);
    final s = S.of(context);
    final gw = _resolveGateway(controller);

    final keys = <Map<String, Object?>>[];
    for (final meta in _catalogFor(tool)) {
      if (!meta.keyed) continue;
      final val = _keyControllerFor(tool, meta.id).text.trim();
      if (val.isNotEmpty) {
        keys.add(<String, Object?>{'tool': tool, 'provider': meta.id, 'apiKey': val});
      }
    }

    final schedulePayload = <String, Object?>{
      'strategy': _draftStrategy,
      'providers': List<String>.from(_draftWebProviders),
      'selected': _draftWebProviders.isNotEmpty ? _draftWebProviders.first : null,
    };

    if (gw == null) {
      setState(() {
        final next = Map<String, dynamic>.from(_webView ?? <String, dynamic>{});
        next[tool] = <String, dynamic>{
          'strategy': _draftStrategy,
          'providers': List<String>.from(_draftWebProviders),
          'selected': _draftWebProviders.isNotEmpty ? _draftWebProviders.first : null,
          'cursor': 0,
        };
        final listKey = tool == 'search' ? 'searchProviders' : 'fetchProviders';
        final list = _webStatusList(tool).map((e) => Map<String, dynamic>.from(e)).toList();
        for (final k in keys) {
          final pid = k['provider'].toString();
          final idx = list.indexWhere((e) => (e['provider'] ?? e['id']) == pid);
          if (idx >= 0) {
            list[idx]['hasApiKey'] = true;
          } else {
            list.add(<String, dynamic>{'provider': pid, 'hasApiKey': true, 'check': null});
          }
        }
        next[listKey] = list;
        _webView = next;
        for (final c in _keyControllers.values) {
          c.clear();
        }
        _webFeedbackOk = true;
        _webFeedback = s.tr('已保存', 'Saved');
      });
      return;
    }

    setState(() {
      _webBusy = 'save';
      _webFeedback = null;
      _providersError = null;
    });
    try {
      final updated = await gw.patchWebProviders(
        search: tool == 'search' ? schedulePayload : null,
        fetch: tool == 'fetch' ? schedulePayload : null,
        keys: keys.isEmpty ? null : keys,
      );
      if (!mounted) return;
      for (final c in _keyControllers.values) {
        c.clear();
      }
      setState(() {
        if (updated != null) _webView = updated;
        _webBusy = null;
        _webFeedbackOk = true;
        _webFeedback = s.tr('已保存', 'Saved');
      });
    } catch (err) {
      if (!mounted) return;
      setState(() {
        _webBusy = null;
        _webFeedbackOk = false;
        _webFeedback = FfiSignInDelegate.formatMobileError(err);
      });
    }
  }

  Future<void> _checkWebProvider(String tool, String providerId) async {
    if (_webBusy != null) return;
    final controller = AppScope.read(context);
    final s = S.of(context);
    final gw = _resolveGateway(controller);

    if (gw == null) {
      setState(() {
        final next = Map<String, dynamic>.from(_webView ?? <String, dynamic>{});
        final listKey = tool == 'search' ? 'searchProviders' : 'fetchProviders';
        final list = _webStatusList(tool).map((e) => Map<String, dynamic>.from(e)).toList();
        final idx = list.indexWhere((e) => (e['provider'] ?? e['id']) == providerId);
        final check = <String, dynamic>{'status': 'passed', 'message': 'OK'};
        if (idx >= 0) {
          list[idx]['check'] = check;
        } else {
          list.add(<String, dynamic>{'provider': providerId, 'hasApiKey': false, 'check': check});
        }
        next[listKey] = list;
        _webView = next;
        _webFeedbackOk = true;
        _webFeedback = s.tr('连通性测试通过', 'Connectivity check passed');
      });
      return;
    }

    setState(() {
      _webBusy = 'check:$providerId';
      _webFeedback = null;
    });
    try {
      final updated = await gw.checkWebProvider(tool: tool, provider: providerId);
      if (!mounted) return;
      setState(() {
        if (updated != null) _webView = updated;
        _webBusy = null;
      });
    } catch (err) {
      if (!mounted) return;
      setState(() {
        _webBusy = null;
        _webFeedbackOk = false;
        _webFeedback = FfiSignInDelegate.formatMobileError(err);
      });
    }
  }

  // ---- Tools & Permissions helpers ----

  List<BuiltinToolGroup> _currentBuiltinGroups(bool isEnterprise) =>
      groupBuiltinTools(_builtinTools, isEnterprise: isEnterprise);

  int _builtinChangesFor(bool isEnterprise) => _tasksLoaded
      ? builtinCustomCount(
          groups: _currentBuiltinGroups(isEnterprise),
          graphicalAvailable: _graphicalAvailable,
          disabledToolIdentifiers: _disabledToolIds,
        )
      : 0;

  List<PluginToolPolicyEntry> get _customizedPluginTools =>
      _pluginTools.where((t) => t.isCustomized).toList(growable: false);

  bool _hasCustomFor(bool isEnterprise) => _builtinChangesFor(isEnterprise) > 0 || _customizedPluginTools.isNotEmpty;

  _PermissionViewMode? _effectivePermissionView(bool isEnterprise) {
    if (isEnterprise) return _PermissionViewMode.custom;
    if (!_tasksLoaded) return _tasksLoadError != null ? _PermissionViewMode.custom : null;
    if (_hasCustomFor(isEnterprise)) return _PermissionViewMode.custom;
    return _viewChoice ?? _PermissionViewMode.smart;
  }

  Future<void> _applyTaskToolFields({
    required bool graphicalAvailable,
    required List<String> disabledToolIdentifiers,
  }) async {
    final controller = AppScope.read(context);
    final isEnterprise = controller.isEnterprise;
    final gw = _resolveGateway(controller);
    final prevGraphical = _graphicalAvailable;
    final prevDisabled = List<String>.from(_disabledToolIds);

    setState(() {
      _graphicalAvailable = graphicalAvailable;
      _disabledToolIds = List<String>.from(disabledToolIdentifiers);
      _saveStatus = 'saving';
      _saveError = null;
    });

    if (gw == null) {
      setState(() => _saveStatus = 'saved');
      return;
    }

    try {
      final latest = await gw.fetchTaskSettings() ?? _latestTaskConfig;
      final merged = mergeTaskToolFields(
        latest: latest,
        graphicalAvailable: graphicalAvailable,
        disabledToolIdentifiers: disabledToolIdentifiers,
        isEnterprise: isEnterprise,
      );
      final saved = await gw.patchTaskSettings(merged);
      if (!mounted) return;
      setState(() {
        if (saved != null) _applyTaskConfig(saved);
        _saveStatus = 'saved';
      });
    } catch (err) {
      if (!mounted) return;
      setState(() {
        _graphicalAvailable = prevGraphical;
        _disabledToolIds = prevDisabled;
        _saveStatus = 'error';
        _saveError = FfiSignInDelegate.formatMobileError(err);
      });
    }
  }

  Future<void> _updatePluginTool(PluginToolPolicyEntry tool, {String? approval, String? catalogMode}) async {
    final controller = AppScope.read(context);
    if (controller.isEnterprise || _pendingPluginTools.contains(tool.name)) return;
    final gw = _resolveGateway(controller);

    if (gw == null) {
      setState(() {
        _pluginTools = _pluginTools
            .map(
              (t) => t.name != tool.name
                  ? t
                  : PluginToolPolicyEntry(
                      name: t.name,
                      source: t.source,
                      access: t.access,
                      catalogMode: catalogMode ?? t.catalogMode,
                      approval: approval ?? t.approval,
                      pluginKey: t.pluginKey,
                      toolName: t.toolName,
                      pluginNameZh: t.pluginNameZh,
                      pluginNameEn: t.pluginNameEn,
                      titleZh: t.titleZh,
                      titleEn: t.titleEn,
                      summaryZh: t.summaryZh,
                      summaryEn: t.summaryEn,
                      description: t.description,
                      risk: t.risk,
                      approvalCustomized: approval != null ? true : t.approvalCustomized,
                      catalogModeCustomized: catalogMode != null ? true : t.catalogModeCustomized,
                    ),
            )
            .toList(growable: false);
      });
      return;
    }

    setState(() {
      _pluginError = null;
      _pendingPluginTools.add(tool.name);
    });
    try {
      final updated = await gw.updatePluginToolPolicy(toolId: tool.name, approval: approval, catalogMode: catalogMode);
      if (!mounted) return;
      setState(() {
        if (updated != null) _applyPluginCatalog(updated);
      });
    } catch (err) {
      if (!mounted) return;
      setState(() => _pluginError = FfiSignInDelegate.formatMobileError(err));
    } finally {
      if (mounted) {
        setState(() => _pendingPluginTools.remove(tool.name));
      }
    }
  }

  Future<void> _updatePluginToolsBatch(
    List<PluginToolPolicyEntry> tools, {
    String? approval,
    String? catalogMode,
  }) async {
    final controller = AppScope.read(context);
    if (controller.isEnterprise || tools.isEmpty) return;
    final names = tools.map((t) => t.name).toSet().toList(growable: false);
    if (names.any(_pendingPluginTools.contains)) return;
    final gw = _resolveGateway(controller);

    if (gw == null) {
      final wanted = names.toSet();
      setState(() {
        _pluginTools = _pluginTools
            .map(
              (t) => !wanted.contains(t.name)
                  ? t
                  : PluginToolPolicyEntry(
                      name: t.name,
                      source: t.source,
                      access: t.access,
                      catalogMode: catalogMode ?? t.catalogMode,
                      approval: approval ?? t.approval,
                      pluginKey: t.pluginKey,
                      toolName: t.toolName,
                      pluginNameZh: t.pluginNameZh,
                      pluginNameEn: t.pluginNameEn,
                      titleZh: t.titleZh,
                      titleEn: t.titleEn,
                      summaryZh: t.summaryZh,
                      summaryEn: t.summaryEn,
                      description: t.description,
                      risk: t.risk,
                      approvalCustomized: approval != null ? true : t.approvalCustomized,
                      catalogModeCustomized: catalogMode != null ? catalogMode != 'auto' : t.catalogModeCustomized,
                    ),
            )
            .toList(growable: false);
      });
      return;
    }

    setState(() {
      _pluginError = null;
      _pendingPluginTools.addAll(names);
    });
    try {
      final updated = await gw.updatePluginToolPoliciesBatch(
        toolIds: names,
        approval: approval,
        catalogMode: catalogMode,
      );
      if (!mounted) return;
      setState(() {
        if (updated != null) _applyPluginCatalog(updated);
      });
    } catch (err) {
      if (!mounted) return;
      setState(() => _pluginError = FfiSignInDelegate.formatMobileError(err));
    } finally {
      if (mounted) {
        setState(() => _pendingPluginTools.removeAll(names));
      }
    }
  }

  Future<void> _openPluginGroupBatchSheet({
    required String groupKey,
    required String groupName,
    required List<PluginToolPolicyEntry> tools,
    required String? currentApproval,
    required String? currentMode,
  }) async {
    if (tools.isEmpty) return;
    final s = S.of(context);
    await showLiquidGlassSheet<void>(
      context: context,
      detents: <double>[_showLoadingMode ? 0.44 : 0.34],
      builder: (sheetContext) {
        final theme = BotSeatTheme.of(sheetContext);
        final p = theme.palette;
        return Padding(
          padding: const EdgeInsets.fromLTRB(20, 4, 20, 14),
          child: Column(
            crossAxisAlignment: CrossAxisAlignment.stretch,
            children: <Widget>[
              Text(
                groupName,
                style: theme.typography.pageTitle.copyWith(fontSize: 17),
                maxLines: 1,
                overflow: TextOverflow.ellipsis,
                textAlign: TextAlign.center,
              ),
              const SizedBox(height: 4),
              Text(
                s.tr('批量修改 ${tools.length} 个工具的权限', 'Batch update ${tools.length} tools'),
                style: theme.typography.caption,
                textAlign: TextAlign.center,
              ),
              const SizedBox(height: 16),
              Text(s.tr('审批方式', 'Approval'), style: theme.typography.caption.copyWith(color: p.text2)),
              const SizedBox(height: 6),
              GlassSegmentedControl<String>(
                key: ValueKey<String>('plugin-group-sheet-approval-$groupKey'),
                selected: currentApproval,
                segments: <GlassSegment<String>>[
                  GlassSegment<String>(
                    key: ValueKey<String>('plugin-group-sheet-$groupKey-allow'),
                    value: 'allow',
                    label: s.tr('允许', 'Allow'),
                  ),
                  GlassSegment<String>(
                    key: ValueKey<String>('plugin-group-sheet-$groupKey-ask'),
                    value: 'ask',
                    label: s.tr('询问', 'Ask'),
                  ),
                  GlassSegment<String>(
                    key: ValueKey<String>('plugin-group-sheet-$groupKey-block'),
                    value: 'block',
                    label: s.tr('禁止', 'Block'),
                  ),
                ],
                onChanged: (v) {
                  Navigator.of(sheetContext).pop();
                  unawaited(_updatePluginToolsBatch(tools, approval: v));
                },
              ),
              if (_showLoadingMode) ...<Widget>[
                const SizedBox(height: 12),
                Text(s.tr('加载方式', 'Loading mode'), style: theme.typography.caption.copyWith(color: p.text2)),
                const SizedBox(height: 6),
                GlassSegmentedControl<String>(
                  key: ValueKey<String>('plugin-group-sheet-mode-$groupKey'),
                  selected: currentMode,
                  segments: <GlassSegment<String>>[
                    GlassSegment<String>(
                      key: ValueKey<String>('plugin-group-sheet-$groupKey-mode-auto'),
                      value: 'auto',
                      label: s.tr('自动', 'Auto'),
                    ),
                    GlassSegment<String>(
                      key: ValueKey<String>('plugin-group-sheet-$groupKey-mode-pin'),
                      value: 'pin',
                      label: s.tr('常驻', 'Pin'),
                    ),
                    GlassSegment<String>(
                      key: ValueKey<String>('plugin-group-sheet-$groupKey-mode-lazy'),
                      value: 'lazy',
                      label: s.tr('按需', 'Lazy'),
                    ),
                  ],
                  onChanged: (v) {
                    Navigator.of(sheetContext).pop();
                    unawaited(_updatePluginToolsBatch(tools, catalogMode: v));
                  },
                ),
              ],
            ],
          ),
        );
      },
    );
  }

  Future<void> _choosePermissionMode(_PermissionViewMode next) async {
    final isEnterprise = AppScope.read(context).isEnterprise;
    if (next == _PermissionViewMode.smart && _hasCustomFor(isEnterprise)) {
      final s = S.of(context);
      final ok = await showShellConfirmSheet(
        context,
        title: s.tr('恢复智能模式？', 'Switch back to Smart mode?'),
        message: s.tr(
          '将重新允许全部内置能力，并将已自定义的插件工具恢复为默认审批和加载策略。',
          'All built-in abilities will be allowed again, and customized plugin tools will return to server defaults.',
        ),
        confirmLabel: s.tr('恢复智能模式', 'Restore Smart'),
      );
      if (!ok || !mounted) return;
      await _restoreSmartMode();
      return;
    }
    setState(() => _viewChoice = next);
  }

  Future<void> _restoreSmartMode() async {
    final controller = AppScope.read(context);
    final gw = _resolveGateway(controller);
    setState(() => _viewChoice = null);
    if (_builtinChangesFor(controller.isEnterprise) > 0) {
      await _applyTaskToolFields(graphicalAvailable: true, disabledToolIdentifiers: const <String>[]);
    }
    if (_customizedPluginTools.isNotEmpty) {
      if (gw == null) {
        setState(() {
          _pluginTools = _pluginTools
              .map(
                (t) => PluginToolPolicyEntry(
                  name: t.name,
                  source: t.source,
                  access: t.access,
                  catalogMode: 'auto',
                  approval: (t.access == 'read' || t.effectivePluginKey == 'whatsapp') ? 'allow' : 'ask',
                  pluginKey: t.pluginKey,
                  toolName: t.toolName,
                  pluginNameZh: t.pluginNameZh,
                  pluginNameEn: t.pluginNameEn,
                  titleZh: t.titleZh,
                  titleEn: t.titleEn,
                  summaryZh: t.summaryZh,
                  summaryEn: t.summaryEn,
                  description: t.description,
                  risk: t.risk,
                  approvalCustomized: false,
                  catalogModeCustomized: false,
                ),
              )
              .toList(growable: false);
        });
      } else {
        setState(() => _pluginError = null);
        try {
          final updated = await gw.resetPluginToolPolicies();
          if (mounted && updated != null) {
            setState(() => _applyPluginCatalog(updated));
          }
        } catch (err) {
          if (mounted) setState(() => _pluginError = FfiSignInDelegate.formatMobileError(err));
        }
      }
    }
  }

  void _addCustomBlockedId() {
    final s = S.of(context);
    final clean = _customIdController.text.trim().toUpperCase();
    if (!_kToolIdRegex.hasMatch(clean)) {
      setState(
        () => _customIdError = s.tr(
          '仅支持大写字母、数字和下划线，且以字母开头。',
          'Use uppercase letters, digits, and underscores starting with a letter.',
        ),
      );
      return;
    }
    if (!_disabledToolIds.contains(clean)) {
      if (_disabledToolIds.length >= _kMaxDisabledTools) {
        setState(
          () => _customIdError = s.tr(
            '最多禁用 $_kMaxDisabledTools 个工具标识。',
            'Up to $_kMaxDisabledTools blocked tool IDs allowed.',
          ),
        );
        return;
      }
      unawaited(
        _applyTaskToolFields(
          graphicalAvailable: _graphicalAvailable,
          disabledToolIdentifiers: <String>[..._disabledToolIds, clean],
        ),
      );
    }
    setState(() {
      _customIdController.clear();
      _customIdError = null;
    });
  }

  // ---- Build: Providers sub-tab ----

  List<Widget> _buildProvidersTab(BuildContext context, AppController controller) {
    final s = S.of(context);
    final p = BotSeatTheme.of(context).palette;

    if (_activeWebTool != null) {
      return _buildWebToolDetail(context, _activeWebTool!);
    }

    String activeSummary(String tool) {
      final section = _webView?[tool] is Map ? _webView![tool] as Map : const <dynamic, dynamic>{};
      final selected = section['selected']?.toString();
      final list = (section['providers'] as List? ?? const <dynamic>[]).map((e) => e.toString()).toList();
      final primary = (selected != null && selected.isNotEmpty) ? selected : (list.isNotEmpty ? list.first : null);
      if (primary == null) return s.tr('已关闭', 'Off');
      final label = _kWebProviderLabels[primary] ?? primary;
      return list.length > 1 ? '$label +${list.length - 1}' : label;
    }

    return <Widget>[
      if (_providersError != null) ShellNotice(tone: NoticeTone.danger, message: _providersError!),
      if (_loadingProviders)
        ShellNotice(message: s.tr('正在加载工具服务商…', 'Loading tool providers…'))
      else
        GroupedSection(
          header: s.tr('网页搜索与抓取服务商', 'Web search & fetch providers'),
          footer: s.tr(
            '为机器人配置联网搜索和网页抓取所使用的外部服务商、故障转移顺序和 API 密钥。',
            'Configure web search and fetch providers, failover priority, and API keys for your bots.',
          ),
          children: <Widget>[
            GroupedRow(
              key: const ValueKey<String>('tools-provider-search-row'),
              icon: BotSeatIcons.search,
              title: s.tr('网页搜索', 'Web search'),
              subtitle: s.tr('联网检索公开信息与最新资料', 'Search public and up-to-date web info'),
              value: activeSummary('search'),
              showChevron: true,
              onTap: () => _openWebToolEditor('search'),
            ),
            GroupedRow(
              key: const ValueKey<String>('tools-provider-fetch-row'),
              icon: BotSeatIcons.globe,
              title: s.tr('网页抓取', 'Web fetch'),
              subtitle: s.tr('按网址抓取网页正文与图片内容', 'Fetch page content and images by URL'),
              value: activeSummary('fetch'),
              showChevron: true,
              onTap: () => _openWebToolEditor('fetch'),
            ),
          ],
        ),
      if (!_loadingProviders)
        Padding(
          padding: const EdgeInsets.symmetric(horizontal: BotSeatMetrics.cardInset + 4, vertical: 6),
          child: Row(
            children: <Widget>[
              Icon(BotSeatIcons.info, size: 14, color: p.muted),
              const SizedBox(width: 6),
              Expanded(
                child: Text(
                  s.tr('密钥在服务端加密保存，提交后不会回显明文。', 'API keys are encrypted on the server and never echoed back.'),
                  style: BotSeatTheme.of(context).typography.caption,
                ),
              ),
            ],
          ),
        ),
    ];
  }

  List<Widget> _buildWebToolDetail(BuildContext context, String tool) {
    final s = S.of(context);
    final theme = BotSeatTheme.of(context);
    final p = theme.palette;
    final catalog = _catalogFor(tool);
    final byId = <String, _WebProviderMeta>{for (final m in catalog) m.id: m};
    final ordered = <_WebProviderMeta>[
      for (final id in _draftWebProviders)
        if (byId.containsKey(id)) byId[id]!,
      for (final m in catalog)
        if (!_draftWebProviders.contains(m.id)) m,
    ];

    return <Widget>[
      Padding(
        padding: const EdgeInsets.symmetric(horizontal: BotSeatMetrics.cardInset, vertical: 4),
        child: Row(
          children: <Widget>[
            InlineCapsuleButton(
              key: const ValueKey<String>('tools-provider-back'),
              label: s.tr('‹ 返回服务商列表', '‹ Tool providers'),
              onPressed: () => setState(() {
                _activeWebTool = null;
                _webFeedback = null;
              }),
            ),
            const SizedBox(width: 8),
            Text(
              tool == 'search' ? s.tr('网页搜索', 'Web search') : s.tr('网页抓取', 'Web fetch'),
              style: theme.typography.rowTitle,
            ),
          ],
        ),
      ),
      if (_webFeedback != null)
        ShellNotice(
          key: const ValueKey<String>('tools-provider-feedback'),
          tone: _webFeedbackOk ? NoticeTone.success : NoticeTone.danger,
          message: _webFeedback!,
        ),
      GroupedSection(
        header: s.tr('调度策略', 'Routing strategy'),
        children: <Widget>[
          GroupedRow(
            title: s.tr('多服务商策略', 'Strategy'),
            trailing: SizedBox(
              width: 196,
              child: GlassSegmentedControl<String>(
                key: const ValueKey<String>('tools-provider-strategy-seg'),
                selected: _draftStrategy,
                segments: <GlassSegment<String>>[
                  GlassSegment<String>(value: 'failover', label: s.tr('故障转移', 'Failover')),
                  GlassSegment<String>(value: 'round_robin', label: s.tr('轮询', 'Round-robin')),
                ],
                onChanged: (v) => setState(() => _draftStrategy = v),
              ),
            ),
          ),
        ],
      ),
      for (final entry in ordered) ...<Widget>[
        () {
          final checked = _draftWebProviders.contains(entry.id);
          final pos = _draftWebProviders.indexOf(entry.id);
          final status = _webStatusFor(tool, entry.id);
          final keySaved = _webHasKey(status);
          final checkMap = status?['check'] is Map ? status!['check'] as Map : null;
          final checkStatus = checkMap?['status']?.toString();
          final checkMsg = checkMap?['message']?.toString() ?? '';
          final checking = _webBusy == 'check:${entry.id}';
          return ShellCard(
            key: ValueKey<String>('tools-web-provider-${entry.id}'),
            child: Column(
              crossAxisAlignment: CrossAxisAlignment.stretch,
              children: <Widget>[
                Row(
                  children: <Widget>[
                    Expanded(
                      child: Column(
                        crossAxisAlignment: CrossAxisAlignment.start,
                        children: <Widget>[
                          Row(
                            children: <Widget>[
                              Flexible(child: Text(entry.name, style: theme.typography.rowTitle)),
                              if (checked) ...<Widget>[
                                const SizedBox(width: 6),
                                StatusPill(
                                  label:
                                      pos == 0 ? s.tr('首选', 'Primary') : s.tr('顺位 ${pos + 1}', 'Priority ${pos + 1}'),
                                  tone: StatusTone.neutral,
                                ),
                              ],
                            ],
                          ),
                          const SizedBox(height: 2),
                          Text(
                            entry.keyed
                                ? (keySaved
                                    ? s.tr('已保存 API 密钥', 'API key saved')
                                    : s.tr('未配置 API 密钥', 'No API key saved'))
                                : s.tr('内置免密钥', 'Built-in · No API key needed'),
                            style: theme.typography.caption,
                          ),
                        ],
                      ),
                    ),
                    CapsuleToggle(
                      key: ValueKey<String>('tools-web-toggle-${entry.id}'),
                      value: checked,
                      semanticLabel: entry.name,
                      onChanged: _webBusy != null
                          ? null
                          : (v) => setState(() {
                                if (v) {
                                  if (!_draftWebProviders.contains(entry.id)) {
                                    _draftWebProviders = <String>[..._draftWebProviders, entry.id];
                                  }
                                } else {
                                  _draftWebProviders = _draftWebProviders.where((id) => id != entry.id).toList();
                                }
                              }),
                    ),
                  ],
                ),
                if (checkStatus == 'passed' || checkStatus == 'failed') ...<Widget>[
                  const SizedBox(height: 6),
                  Row(
                    children: <Widget>[
                      StatusPill(
                        label: checkStatus == 'passed'
                            ? s.tr('已验证', 'Verified')
                            : (checkMsg.isNotEmpty ? checkMsg : s.tr('测试失败', 'Failed')),
                        tone: checkStatus == 'passed' ? StatusTone.success : StatusTone.overdue,
                      ),
                    ],
                  ),
                ],
                if (entry.keyed) ...<Widget>[
                  const SizedBox(height: 6),
                  ShellTextField(
                    controller: _keyControllerFor(tool, entry.id),
                    fieldKey: ValueKey<String>('tools-web-key-${entry.id}'),
                    placeholder: keySaved
                        ? s.tr('已保存密钥（留空保持不变）', 'Key saved (leave blank to keep)')
                        : s.tr('输入 API 密钥', 'Enter API key'),
                    obscureText: true,
                    mono: true,
                  ),
                ],
                const SizedBox(height: 8),
                Row(
                  children: <Widget>[
                    InlineCapsuleButton(
                      key: ValueKey<String>('tools-web-check-${entry.id}'),
                      label: checking ? s.tr('测试中…', 'Checking…') : s.tr('测试连通性', 'Check'),
                      onPressed: _webBusy != null ? null : () => unawaited(_checkWebProvider(tool, entry.id)),
                    ),
                    const Spacer(),
                    if (checked) ...<Widget>[
                      GestureDetector(
                        key: ValueKey<String>('tools-web-up-${entry.id}'),
                        onTap: pos <= 0
                            ? null
                            : () => setState(() {
                                  final copy = List<String>.from(_draftWebProviders);
                                  final tmp = copy[pos - 1];
                                  copy[pos - 1] = copy[pos];
                                  copy[pos] = tmp;
                                  _draftWebProviders = copy;
                                }),
                        child: Padding(
                          padding: const EdgeInsets.all(8),
                          child: Icon(BotSeatIcons.arrowUp, size: 18, color: pos <= 0 ? p.faint : p.text),
                        ),
                      ),
                      GestureDetector(
                        key: ValueKey<String>('tools-web-down-${entry.id}'),
                        onTap: pos >= _draftWebProviders.length - 1
                            ? null
                            : () => setState(() {
                                  final copy = List<String>.from(_draftWebProviders);
                                  final tmp = copy[pos + 1];
                                  copy[pos + 1] = copy[pos];
                                  copy[pos] = tmp;
                                  _draftWebProviders = copy;
                                }),
                        child: Padding(
                          padding: const EdgeInsets.all(8),
                          child: Icon(
                            BotSeatIcons.arrowDown,
                            size: 18,
                            color: pos >= _draftWebProviders.length - 1 ? p.faint : p.text,
                          ),
                        ),
                      ),
                    ],
                  ],
                ),
              ],
            ),
          );
        }(),
      ],
      const SizedBox(height: 10),
      Padding(
        padding: const EdgeInsets.symmetric(horizontal: BotSeatMetrics.cardInset),
        child: PrimaryActionPill(
          key: const ValueKey<String>('tools-provider-save-btn'),
          label: _webBusy == 'save' ? s.tr('保存中…', 'Saving…') : s.save,
          expand: true,
          onPressed: _webBusy != null ? null : () => unawaited(_saveWebProviders()),
        ),
      ),
    ];
  }

  // ---- Build: Tools & Permissions sub-tab ----

  List<Widget> _buildPermissionsTab(BuildContext context, AppController controller) {
    final s = S.of(context);
    final theme = BotSeatTheme.of(context);
    final p = theme.palette;
    final isEnterprise = controller.isEnterprise;
    final isZh = s.isZh;
    final viewMode = _effectivePermissionView(isEnterprise);
    final groups = _currentBuiltinGroups(isEnterprise);
    final builtinTotal = groups.fold<int>(0, (sum, g) => sum + g.tools.length);
    final q = _searchController.text.trim().toLowerCase();

    bool matchesQuery(List<String?> texts) {
      if (q.isEmpty) return true;
      return texts.any((t) => t != null && t.toLowerCase().contains(q));
    }

    final saveFeedback = _saveStatus == 'idle'
        ? null
        : ShellNotice(
            key: const ValueKey<String>('tools-perm-feedback'),
            tone: _saveStatus == 'error'
                ? NoticeTone.danger
                : (_saveStatus == 'saved' ? NoticeTone.success : NoticeTone.info),
            message: switch (_saveStatus) {
              'saving' => s.tr('正在保存更改…', 'Saving changes…'),
              'saved' => s.tr('已保存，从下一条消息开始生效。', 'Saved. Takes effect on the next message.'),
              _ => s.tr('保存失败：${_saveError ?? ''}', 'Save failed: ${_saveError ?? ''}'),
            },
          );

    final widgets = <Widget>[];

    if (!isEnterprise) {
      widgets.add(
        GroupedSection(
          footer: viewMode == _PermissionViewMode.custom
              ? s.tr(
                  '自定义模式允许逐项控制内置能力与插件工具审批策略。',
                  'Custom mode lets you configure each built-in ability and plugin tool policy.',
                )
              : s.tr(
                  '智能模式会自动启用全部内置能力，并按风险级别管理插件工具审批。',
                  'Smart mode enables all built-in abilities and uses default plugin approval rules.',
                ),
          children: <Widget>[
            GroupedRow(
              title: s.tr('权限模式', 'Permission mode'),
              trailing: SizedBox(
                width: 172,
                child: GlassSegmentedControl<_PermissionViewMode>(
                  key: const ValueKey<String>('tools-mode-seg'),
                  selected: viewMode ?? _PermissionViewMode.smart,
                  segments: <GlassSegment<_PermissionViewMode>>[
                    GlassSegment<_PermissionViewMode>(value: _PermissionViewMode.smart, label: s.tr('智能', 'Smart')),
                    GlassSegment<_PermissionViewMode>(value: _PermissionViewMode.custom, label: s.tr('自定义', 'Custom')),
                  ],
                  onChanged: (next) => unawaited(_choosePermissionMode(next)),
                ),
              ),
            ),
          ],
        ),
      );
    }

    if (_tasksLoadError != null) {
      widgets.add(
        ShellNotice(
          tone: NoticeTone.danger,
          title: s.tr('读取工具配置失败', 'Could not load tool settings'),
          message: _tasksLoadError!,
        ),
      );
    }

    if (_loadingPermissions && viewMode == null) {
      widgets.add(ShellNotice(message: s.tr('正在读取工具权限配置…', 'Loading tool permissions…')));
      return widgets;
    }

    if (viewMode == _PermissionViewMode.smart) {
      final allowCount = _pluginTools.where((t) => t.approval == 'allow').length;
      final askCount = _pluginTools.where((t) => t.approval == 'ask').length;
      final pluginSummary = _pluginTools.isEmpty
          ? s.tr(
              '尚未安装插件工具，安装后只读操作默认允许、写入操作默认询问。',
              'No plugin tools installed yet; read tools default to allow and write tools default to ask.',
            )
          : askCount == 0
              ? s.tr(
                  '${_pluginTools.length} 个插件工具均设为自动允许。', 'All ${_pluginTools.length} plugin tools are set to allow.')
              : allowCount == 0
                  ? s.tr(
                      '${_pluginTools.length} 个插件工具均会在执行前询问确认。',
                      'All ${_pluginTools.length} plugin tools ask before running.',
                    )
                  : s.tr(
                      '${_pluginTools.length} 个插件工具：$allowCount 个只读自动允许，$askCount 个写入前询问确认。',
                      '${_pluginTools.length} plugin tools: $allowCount read-only allowed, $askCount write tools ask first.',
                    );
      widgets.add(
        GroupedSection(
          key: const ValueKey<String>('tools-smart-summary'),
          header: s.tr('当前智能策略', 'Active smart policy'),
          footer: s.tr('需要精细控制某项能力时，切换到「自定义」即可随时调整。', 'Switch to Custom anytime to fine-tune individual abilities.'),
          children: <Widget>[
            GroupedRow(
              icon: BotSeatIcons.checkCircle,
              title: s.tr(
                '已允许全部 $builtinTotal 项内置能力（含云电脑桌面）',
                'All $builtinTotal built-in abilities allowed (including cloud desktop)',
              ),
            ),
            GroupedRow(icon: BotSeatIcons.checkCircle, title: pluginSummary),
            GroupedRow(
              icon: BotSeatIcons.checkCircle,
              title: s.tr('插件工具按需自动加载，降低上下文占用', 'Plugin tools load automatically on demand'),
            ),
          ],
        ),
      );
      if (saveFeedback != null) widgets.add(saveFeedback);
      if (_pluginError != null) widgets.add(ShellNotice(tone: NoticeTone.danger, message: _pluginError!));
      return widgets;
    }

    // ---- Custom view ----
    final matchedBuiltinGroups = <({BuiltinToolGroup group, List<BuiltinToolEntry> shown})>[];
    for (final g in groups) {
      final shown = g.tools
          .where((t) => matchesQuery(<String?>[
                t.displayTitle(),
                t.name,
                t.identifier,
                t.description,
                g.name(isZh: true),
                g.name(isZh: false),
              ]))
          .toList(growable: false);
      if (q.isNotEmpty && shown.isEmpty) continue;
      matchedBuiltinGroups.add((group: g, shown: shown));
    }
    final matchedBuiltinTools = <BuiltinToolEntry>[
      for (final entry in matchedBuiltinGroups) ...entry.shown,
    ];
    final matchedBuiltinAllowed = matchedBuiltinTools
        .where((t) => !isBuiltinToolBlocked(t.name, _disabledToolIds, serverIdentifier: t.identifier))
        .length;

    final pluginGroupsMap = <String, ({String name, List<PluginToolPolicyEntry> tools})>{};
    for (final tool in _pluginTools) {
      final k = tool.effectivePluginKey;
      final existing = pluginGroupsMap[k];
      if (existing != null) {
        existing.tools.add(tool);
      } else {
        pluginGroupsMap[k] = (name: tool.displayPluginName(isZh: isZh), tools: <PluginToolPolicyEntry>[tool]);
      }
    }
    final pluginGroups = pluginGroupsMap.entries.toList()..sort((a, b) => a.value.name.compareTo(b.value.name));
    final matchedPluginGroups =
        <({String key, String name, List<PluginToolPolicyEntry> all, List<PluginToolPolicyEntry> shown})>[];
    for (final entry in pluginGroups) {
      final filteredTools = entry.value.tools.where((tool) {
        final title = tool.displayTitle(isZh: isZh);
        final summary = tool.displaySummary(isZh: isZh);
        return matchesQuery(<String?>[
          title,
          tool.titleZh,
          tool.titleEn,
          tool.name,
          tool.toolName,
          summary,
          tool.summaryZh,
          tool.summaryEn,
          tool.description,
          entry.value.name,
          tool.pluginNameZh,
          tool.pluginNameEn,
          tool.effectivePluginKey,
        ]);
      }).toList(growable: false);
      if (q.isNotEmpty && filteredTools.isEmpty) continue;
      matchedPluginGroups.add((
        key: entry.key,
        name: entry.value.name,
        all: entry.value.tools,
        shown: filteredTools,
      ));
    }
    final matchedPluginTools = <PluginToolPolicyEntry>[
      for (final entry in matchedPluginGroups) ...entry.shown,
    ];
    final matchedPluginBusy = matchedPluginTools.any((t) => _pendingPluginTools.contains(t.name));

    String? commonApproval(List<PluginToolPolicyEntry> items) {
      if (items.isEmpty) return null;
      final first = items.first.approval;
      return items.every((t) => t.approval == first) ? first : null;
    }

    String? commonCatalogMode(List<PluginToolPolicyEntry> items) {
      if (items.isEmpty) return null;
      final first = items.first.catalogMode;
      return items.every((t) => t.catalogMode == first) ? first : null;
    }

    widgets.add(
      Padding(
        padding: const EdgeInsets.symmetric(horizontal: BotSeatMetrics.cardInset, vertical: 6),
        child: SearchPillField(
          key: const ValueKey<String>('tools-perm-search'),
          controller: _searchController,
          placeholder: s.tr('搜索内置能力或插件工具', 'Search built-in abilities or plugin tools'),
          onChanged: (_) => setState(() {}),
        ),
      ),
    );

    final showBuiltinBatch = matchedBuiltinTools.isNotEmpty;
    final showPluginBatch = !isEnterprise && matchedPluginTools.isNotEmpty;
    if (showBuiltinBatch || showPluginBatch) {
      final commonBatchApproval = commonApproval(matchedPluginTools);
      final commonBatchMode = commonCatalogMode(matchedPluginTools);
      widgets.add(
        ShellCard(
          key: const ValueKey<String>('tools-batch-bar'),
          margin: const EdgeInsets.fromLTRB(BotSeatMetrics.cardInset, 4, BotSeatMetrics.cardInset, 4),
          padding: const EdgeInsets.fromLTRB(14, 12, 14, 12),
          child: Column(
            crossAxisAlignment: CrossAxisAlignment.stretch,
            children: <Widget>[
              Text(
                q.isNotEmpty
                    ? s.tr('批量修改搜索结果', 'Batch edit search results')
                    : s.tr('批量修改权限', 'Batch edit permissions'),
                style: theme.typography.caption.copyWith(fontWeight: FontWeight.w600),
              ),
              if (showBuiltinBatch) ...<Widget>[
                const SizedBox(height: 8),
                Row(
                  children: <Widget>[
                    Expanded(
                      child: Text(
                        s.tr(
                          '内置能力（$matchedBuiltinAllowed/${matchedBuiltinTools.length}）',
                          'Built-in ($matchedBuiltinAllowed/${matchedBuiltinTools.length})',
                        ),
                        style: theme.typography.rowTitle.copyWith(fontSize: 13.5),
                      ),
                    ),
                    InlineCapsuleButton(
                      key: const ValueKey<String>('tools-batch-builtin-allow'),
                      label: s.tr('全部允许', 'Allow all'),
                      outlined: true,
                      onPressed: (!_tasksLoaded || matchedBuiltinAllowed == matchedBuiltinTools.length)
                          ? null
                          : () {
                              var next = List<String>.from(_disabledToolIds);
                              for (final t in matchedBuiltinTools) {
                                next = setBuiltinToolBlocked(t.name, false, next, serverIdentifier: t.identifier);
                              }
                              unawaited(
                                _applyTaskToolFields(
                                  graphicalAvailable: _graphicalAvailable,
                                  disabledToolIdentifiers: next,
                                ),
                              );
                            },
                    ),
                    const SizedBox(width: 6),
                    InlineCapsuleButton(
                      key: const ValueKey<String>('tools-batch-builtin-block'),
                      label: s.tr('全部禁止', 'Disable all'),
                      outlined: true,
                      onPressed: (!_tasksLoaded || matchedBuiltinAllowed == 0)
                          ? null
                          : () {
                              var next = List<String>.from(_disabledToolIds);
                              for (final t in matchedBuiltinTools) {
                                next = setBuiltinToolBlocked(t.name, true, next, serverIdentifier: t.identifier);
                              }
                              unawaited(
                                _applyTaskToolFields(
                                  graphicalAvailable: _graphicalAvailable,
                                  disabledToolIdentifiers: next,
                                ),
                              );
                            },
                    ),
                  ],
                ),
              ],
              if (showPluginBatch) ...<Widget>[
                if (showBuiltinBatch)
                  Container(
                    margin: const EdgeInsets.only(top: 10),
                    padding: const EdgeInsets.only(top: 10),
                    decoration: BoxDecoration(
                      border: Border(top: BorderSide(color: p.settingsBorder, width: 0.5)),
                    ),
                    child: Text(
                      s.tr(
                        '插件工具（${matchedPluginTools.length} 个）',
                        'Plugin tools (${matchedPluginTools.length})',
                      ),
                      style: theme.typography.rowTitle.copyWith(fontSize: 13.5),
                    ),
                  )
                else ...<Widget>[
                  const SizedBox(height: 8),
                  Text(
                    s.tr(
                      '插件工具（${matchedPluginTools.length} 个）',
                      'Plugin tools (${matchedPluginTools.length})',
                    ),
                    style: theme.typography.rowTitle.copyWith(fontSize: 13.5),
                  ),
                ],
                const SizedBox(height: 4),
                GlassSegmentedControl<String>(
                  key: const ValueKey<String>('tools-batch-plugin'),
                  selected: commonBatchApproval,
                  enabled: !matchedPluginBusy,
                  segments: <GlassSegment<String>>[
                    GlassSegment<String>(
                      key: const ValueKey<String>('tools-batch-plugin-allow'),
                      value: 'allow',
                      label: s.tr('全部允许', 'Allow all'),
                    ),
                    GlassSegment<String>(
                      key: const ValueKey<String>('tools-batch-plugin-ask'),
                      value: 'ask',
                      label: s.tr('全部询问', 'Ask all'),
                    ),
                    GlassSegment<String>(
                      key: const ValueKey<String>('tools-batch-plugin-block'),
                      value: 'block',
                      label: s.tr('全部禁止', 'Block all'),
                    ),
                  ],
                  onChanged: (v) => unawaited(_updatePluginToolsBatch(matchedPluginTools, approval: v)),
                ),
                if (_showLoadingMode) ...<Widget>[
                  const SizedBox(height: 4),
                  GlassSegmentedControl<String>(
                    key: const ValueKey<String>('tools-batch-plugin-mode'),
                    selected: commonBatchMode,
                    enabled: !matchedPluginBusy,
                    segments: <GlassSegment<String>>[
                      GlassSegment<String>(
                        key: const ValueKey<String>('tools-batch-plugin-mode-auto'),
                        value: 'auto',
                        label: s.tr('自动', 'Auto'),
                      ),
                      GlassSegment<String>(
                        key: const ValueKey<String>('tools-batch-plugin-mode-pin'),
                        value: 'pin',
                        label: s.tr('常驻', 'Pin'),
                      ),
                      GlassSegment<String>(
                        key: const ValueKey<String>('tools-batch-plugin-mode-lazy'),
                        value: 'lazy',
                        label: s.tr('按需', 'Lazy'),
                      ),
                    ],
                    onChanged: (v) => unawaited(_updatePluginToolsBatch(matchedPluginTools, catalogMode: v)),
                  ),
                ],
              ],
            ],
          ),
        ),
      );
    }

    // 1. Built-in abilities section
    widgets.add(
      GroupedSection(
        key: const ValueKey<String>('tools-builtin-graphical-section'),
        header: s.tr('内置能力', 'Built-in abilities'),
        children: <Widget>[
          GroupedRow(
            title: s.tr('允许云电脑图形界面', 'Allow cloud desktop GUI'),
            subtitle: s.tr('关闭后机器人仅可使用终端与无头浏览器', 'When off, bots only use terminal and headless browser'),
            trailing: CapsuleToggle(
              key: const ValueKey<String>('tools-graphical-toggle'),
              value: _graphicalAvailable,
              semanticLabel: s.tr('允许云电脑图形界面', 'Allow cloud desktop GUI'),
              onChanged: !_tasksLoaded
                  ? null
                  : (v) => unawaited(
                        _applyTaskToolFields(graphicalAvailable: v, disabledToolIdentifiers: _disabledToolIds),
                      ),
            ),
          ),
        ],
      ),
    );
    widgets.add(const SizedBox(height: 8));

    const groupCardMargin = EdgeInsets.fromLTRB(BotSeatMetrics.cardInset, 0, BotSeatMetrics.cardInset, 8);
    const groupCardPadding = EdgeInsets.fromLTRB(14, 10, 12, 10);

    final builtinGroupWidgets = <Widget>[];
    for (final entry in matchedBuiltinGroups) {
      final g = entry.group;
      final shown = entry.shown;
      final scopeTools = q.isNotEmpty ? shown : g.tools;
      final allowed = scopeTools
          .where((t) => !isBuiltinToolBlocked(t.name, _disabledToolIds, serverIdentifier: t.identifier))
          .length;
      final open = q.isNotEmpty || _openGroups.contains(g.id);
      builtinGroupWidgets.add(
        ShellCard(
          key: ValueKey<String>('builtin-group-${g.id}'),
          margin: groupCardMargin,
          padding: groupCardPadding,
          child: Column(
            crossAxisAlignment: CrossAxisAlignment.stretch,
            children: <Widget>[
              ConstrainedBox(
                constraints: const BoxConstraints(minHeight: BotSeatMetrics.minTouchTarget),
                child: Row(
                  children: <Widget>[
                    Expanded(
                      child: GestureDetector(
                        key: ValueKey<String>('builtin-group-expand-${g.id}'),
                        behavior: HitTestBehavior.opaque,
                        onTap: () => setState(() {
                          if (!_openGroups.add(g.id)) _openGroups.remove(g.id);
                        }),
                        child: Row(
                          children: <Widget>[
                            Icon(open ? BotSeatIcons.chevronDown : BotSeatIcons.chevronRight, size: 16, color: p.muted),
                            const SizedBox(width: 6),
                            Flexible(
                              child: Text(
                                g.name(isZh: isZh),
                                maxLines: 1,
                                overflow: TextOverflow.ellipsis,
                                style: theme.typography.rowTitle,
                              ),
                            ),
                            const SizedBox(width: 8),
                            Text('$allowed/${scopeTools.length}', style: theme.typography.caption),
                          ],
                        ),
                      ),
                    ),
                    const SizedBox(width: 8),
                    CapsuleToggle(
                      key: ValueKey<String>('builtin-group-toggle-${g.id}'),
                      value: allowed == scopeTools.length,
                      semanticLabel: g.name(isZh: isZh),
                      onChanged: !_tasksLoaded
                          ? null
                          : (checked) {
                              var next = List<String>.from(_disabledToolIds);
                              for (final t in scopeTools) {
                                next = setBuiltinToolBlocked(t.name, !checked, next, serverIdentifier: t.identifier);
                              }
                              unawaited(
                                _applyTaskToolFields(
                                  graphicalAvailable: _graphicalAvailable,
                                  disabledToolIdentifiers: next,
                                ),
                              );
                            },
                    ),
                  ],
                ),
              ),
              if (open)
                for (final tool in shown) ...<Widget>[
                  Container(
                    key: ValueKey<String>('builtin-tool-${tool.name}'),
                    margin: const EdgeInsets.only(top: 10),
                    padding: const EdgeInsets.only(top: 10, left: 10),
                    decoration: BoxDecoration(
                      border: Border(top: BorderSide(color: p.settingsBorder, width: 0.5)),
                    ),
                    child: Row(
                      crossAxisAlignment: CrossAxisAlignment.start,
                      children: <Widget>[
                        Expanded(
                          child: Column(
                            crossAxisAlignment: CrossAxisAlignment.start,
                            children: <Widget>[
                              Text(tool.displayTitle(), style: theme.typography.rowTitle.copyWith(fontSize: 14)),
                              const SizedBox(height: 1),
                              Text(tool.name, style: theme.typography.mono.copyWith(fontSize: 11, color: p.muted)),
                              if (tool.description.isNotEmpty) ...<Widget>[
                                const SizedBox(height: 2),
                                Text(tool.description, style: theme.typography.caption),
                              ],
                            ],
                          ),
                        ),
                        const SizedBox(width: 8),
                        CapsuleToggle(
                          key: ValueKey<String>('builtin-tool-toggle-${tool.name}'),
                          value: !isBuiltinToolBlocked(tool.name, _disabledToolIds, serverIdentifier: tool.identifier),
                          semanticLabel: tool.displayTitle(),
                          onChanged: !_tasksLoaded
                              ? null
                              : (checked) {
                                  final next = setBuiltinToolBlocked(
                                    tool.name,
                                    !checked,
                                    _disabledToolIds,
                                    serverIdentifier: tool.identifier,
                                  );
                                  unawaited(
                                    _applyTaskToolFields(
                                      graphicalAvailable: _graphicalAvailable,
                                      disabledToolIdentifiers: next,
                                    ),
                                  );
                                },
                        ),
                      ],
                    ),
                  ),
                ],
            ],
          ),
        ),
      );
    }

    if (builtinGroupWidgets.isEmpty) {
      widgets.add(ShellNotice(message: s.tr('没有匹配的内置能力。', 'No matching built-in abilities.')));
    } else {
      widgets.addAll(builtinGroupWidgets);
    }

    if (saveFeedback != null) widgets.add(saveFeedback);

    // 2. Plugin tools section
    widgets.add(
      GroupedSection(
        key: const ValueKey<String>('tools-plugin-header-section'),
        header: s.tr('插件与 MCP 工具', 'Plugin & MCP tools'),
        footer: _showLoadingMode
            ? s.tr(
                '自动模式下，插件工具总数超过 $_lazyThreshold 个时将按需加载。',
                'In Auto mode, tools load on demand once total plugin tools exceed $_lazyThreshold.',
              )
            : null,
        children: <Widget>[
          if (pluginGroups.isNotEmpty)
            GroupedRow(
              title: s.tr('显示工具加载方式', 'Show loading mode'),
              trailing: CapsuleToggle(
                key: const ValueKey<String>('tools-show-loading-toggle'),
                value: _showLoadingMode,
                semanticLabel: s.tr('显示工具加载方式', 'Show loading mode'),
                onChanged: (v) => setState(() => _showLoadingMode = v),
              ),
            )
          else
            GroupedRow(
              title: s.tr('暂无已安装的插件工具', 'No plugin tools installed'),
              subtitle: s.tr(
                '安装插件或 MCP 服务后，可在此控制每个工具的审批策略。',
                'Install plugins or MCP servers to manage tool approvals here.',
              ),
            ),
        ],
      ),
    );

    if (isEnterprise) {
      widgets.add(
        ShellNotice(
          tone: NoticeTone.info,
          title: s.readOnly,
          message: s.tr(
            '企业空间中插件工具的审批与加载策略由管理员统一管理。',
            'Plugin tool approvals and loading modes are managed by your enterprise administrator.',
          ),
        ),
      );
    }

    if (matchedPluginGroups.isNotEmpty) {
      widgets.add(const SizedBox(height: 8));
    }

    for (final entry in matchedPluginGroups) {
      final filteredTools = entry.shown;
      final groupKey = 'plugin:${entry.key}';
      final open = q.isNotEmpty || _openGroups.contains(groupKey);
      final groupBusy = filteredTools.any((t) => _pendingPluginTools.contains(t.name));
      final groupCommon = commonApproval(filteredTools);
      final groupCommonMode = commonCatalogMode(filteredTools);
      final groupPillLabel = switch (groupCommon) {
        'allow' => s.tr('允许', 'Allow'),
        'ask' => s.tr('询问', 'Ask'),
        'block' => s.tr('禁止', 'Block'),
        _ => s.tr('混合', 'Mixed'),
      };
      final Color groupPillBg;
      final Color groupPillFg;
      switch (groupCommon) {
        case 'allow':
          groupPillBg = p.ok.withValues(alpha: p.isDark ? 0.22 : 0.12);
          groupPillFg = p.ok;
        case 'ask':
          groupPillBg = p.warn.withValues(alpha: p.isDark ? 0.22 : 0.12);
          groupPillFg = p.warn;
        case 'block':
          groupPillBg = p.danger.withValues(alpha: p.isDark ? 0.22 : 0.12);
          groupPillFg = p.danger;
        default:
          groupPillBg = p.surface;
          groupPillFg = p.text2;
      }
      final countText = q.isNotEmpty && filteredTools.length < entry.all.length
          ? '${filteredTools.length}/${entry.all.length}'
          : s.tr('${entry.all.length} 项', '${entry.all.length}');
      widgets.add(
        ShellCard(
          key: ValueKey<String>('plugin-group-${entry.key}'),
          margin: groupCardMargin,
          padding: groupCardPadding,
          child: Column(
            crossAxisAlignment: CrossAxisAlignment.stretch,
            children: <Widget>[
              ConstrainedBox(
                constraints: const BoxConstraints(minHeight: BotSeatMetrics.minTouchTarget),
                child: Row(
                  children: <Widget>[
                    Expanded(
                      child: GestureDetector(
                        key: ValueKey<String>('plugin-group-expand-${entry.key}'),
                        behavior: HitTestBehavior.opaque,
                        onTap: () => setState(() {
                          if (!_openGroups.add(groupKey)) _openGroups.remove(groupKey);
                        }),
                        child: Row(
                          children: <Widget>[
                            Icon(open ? BotSeatIcons.chevronDown : BotSeatIcons.chevronRight, size: 16, color: p.muted),
                            const SizedBox(width: 6),
                            Flexible(
                              child: Text(
                                entry.name,
                                maxLines: 1,
                                overflow: TextOverflow.ellipsis,
                                style: theme.typography.rowTitle,
                              ),
                            ),
                            const SizedBox(width: 8),
                            Text(countText, style: theme.typography.caption),
                          ],
                        ),
                      ),
                    ),
                    const SizedBox(width: 8),
                    Semantics(
                      button: !isEnterprise,
                      label: s.tr('批量设置「${entry.name}」权限：$groupPillLabel', 'Batch permission for ${entry.name}: $groupPillLabel'),
                      child: GestureDetector(
                        key: ValueKey<String>('plugin-group-policy-pill-${entry.key}'),
                        behavior: HitTestBehavior.opaque,
                        onTap: isEnterprise || groupBusy || filteredTools.isEmpty
                            ? null
                            : () => unawaited(
                                  _openPluginGroupBatchSheet(
                                    groupKey: entry.key,
                                    groupName: entry.name,
                                    tools: filteredTools,
                                    currentApproval: groupCommon,
                                    currentMode: groupCommonMode,
                                  ),
                                ),
                        child: SizedBox(
                          height: BotSeatMetrics.minTouchTarget,
                          child: Center(
                            child: Container(
                              constraints: const BoxConstraints(minWidth: 52),
                              height: 28,
                              padding: const EdgeInsets.symmetric(horizontal: 10),
                              decoration: BoxDecoration(
                                color: groupPillBg,
                                borderRadius: BorderRadius.circular(14),
                              ),
                              alignment: Alignment.center,
                              child: Text(
                                groupPillLabel,
                                style: theme.typography.caption.copyWith(
                                  color: groupPillFg,
                                  fontWeight: uiWeight(FontWeight.w600),
                                ),
                              ),
                            ),
                          ),
                        ),
                      ),
                    ),
                  ],
                ),
              ),
              if (open && !isEnterprise && filteredTools.isNotEmpty)
                Container(
                  key: ValueKey<String>('plugin-group-batch-${entry.key}'),
                  margin: const EdgeInsets.only(top: 10),
                  padding: const EdgeInsets.only(top: 10, left: 10),
                  decoration: BoxDecoration(
                    border: Border(top: BorderSide(color: p.settingsBorder, width: 0.5)),
                  ),
                  child: Column(
                    crossAxisAlignment: CrossAxisAlignment.stretch,
                    children: <Widget>[
                      Text(
                        q.isNotEmpty && filteredTools.length < entry.all.length
                            ? s.tr(
                                '批量设置匹配项（${filteredTools.length}/${entry.all.length}）',
                                'Batch set matches (${filteredTools.length}/${entry.all.length})',
                              )
                            : s.tr(
                                '批量设置全部 ${filteredTools.length} 个工具',
                                'Batch set all ${filteredTools.length} tools',
                              ),
                        style: theme.typography.caption,
                      ),
                      const SizedBox(height: 4),
                      GlassSegmentedControl<String>(
                        key: ValueKey<String>('plugin-group-batch-approval-${entry.key}'),
                        selected: groupCommon,
                        enabled: !groupBusy,
                        segments: <GlassSegment<String>>[
                          GlassSegment<String>(
                            key: ValueKey<String>('plugin-group-batch-${entry.key}-allow'),
                            value: 'allow',
                            label: s.tr('允许', 'Allow'),
                          ),
                          GlassSegment<String>(
                            key: ValueKey<String>('plugin-group-batch-${entry.key}-ask'),
                            value: 'ask',
                            label: s.tr('询问', 'Ask'),
                          ),
                          GlassSegment<String>(
                            key: ValueKey<String>('plugin-group-batch-${entry.key}-block'),
                            value: 'block',
                            label: s.tr('禁止', 'Block'),
                          ),
                        ],
                        onChanged: (v) => unawaited(_updatePluginToolsBatch(filteredTools, approval: v)),
                      ),
                      if (_showLoadingMode) ...<Widget>[
                        const SizedBox(height: 4),
                        GlassSegmentedControl<String>(
                          key: ValueKey<String>('plugin-group-batch-mode-${entry.key}'),
                          selected: groupCommonMode,
                          enabled: !groupBusy,
                          segments: <GlassSegment<String>>[
                            GlassSegment<String>(
                              key: ValueKey<String>('plugin-group-batch-${entry.key}-mode-auto'),
                              value: 'auto',
                              label: s.tr('自动', 'Auto'),
                            ),
                            GlassSegment<String>(
                              key: ValueKey<String>('plugin-group-batch-${entry.key}-mode-pin'),
                              value: 'pin',
                              label: s.tr('常驻', 'Pin'),
                            ),
                            GlassSegment<String>(
                              key: ValueKey<String>('plugin-group-batch-${entry.key}-mode-lazy'),
                              value: 'lazy',
                              label: s.tr('按需', 'Lazy'),
                            ),
                          ],
                          onChanged: (v) => unawaited(_updatePluginToolsBatch(filteredTools, catalogMode: v)),
                        ),
                      ],
                    ],
                  ),
                ),
              if (open)
                for (final tool in filteredTools) ...<Widget>[
                  () {
                    final risk = tool.effectiveRisk;
                    final riskTone = switch (risk) {
                      'read' => StatusTone.success,
                      'destructive' => StatusTone.overdue,
                      _ => StatusTone.pendingApproval,
                    };
                    final riskLabel = switch (risk) {
                      'read' => s.tr('只读', 'Read'),
                      'destructive' => s.tr('高风险', 'Destructive'),
                      _ => s.tr('写入', 'Write'),
                    };
                    final summary = tool.displaySummary(isZh: isZh);
                    final pending = _pendingPluginTools.contains(tool.name);
                    return Container(
                      key: ValueKey<String>('plugin-tool-${tool.name}'),
                      margin: const EdgeInsets.only(top: 10),
                      padding: const EdgeInsets.only(top: 10, left: 10),
                      decoration: BoxDecoration(
                        border: Border(top: BorderSide(color: p.settingsBorder, width: 0.5)),
                      ),
                      child: Column(
                        crossAxisAlignment: CrossAxisAlignment.start,
                        children: <Widget>[
                          Row(
                            children: <Widget>[
                              Expanded(
                                child: Text(
                                  tool.displayTitle(isZh: isZh),
                                  style: theme.typography.rowTitle.copyWith(fontSize: 14),
                                ),
                              ),
                              StatusPill(label: riskLabel, tone: riskTone),
                            ],
                          ),
                          const SizedBox(height: 2),
                          Text(tool.name, style: theme.typography.mono.copyWith(fontSize: 11, color: p.muted)),
                          if (summary != null) ...<Widget>[
                            const SizedBox(height: 2),
                            Text(summary, style: theme.typography.caption),
                          ],
                          const SizedBox(height: 8),
                          if (isEnterprise)
                            Row(
                              children: <Widget>[
                                StatusPill(
                                  label: switch (tool.approval) {
                                    'allow' => s.tr('允许', 'Allow'),
                                    'block' => s.tr('禁止', 'Block'),
                                    _ => s.tr('询问', 'Ask'),
                                  },
                                  tone: StatusTone.neutral,
                                ),
                                if (_showLoadingMode) ...<Widget>[
                                  const SizedBox(width: 6),
                                  StatusPill(
                                    label: switch (tool.catalogMode) {
                                      'pin' => s.tr('常驻', 'Pin'),
                                      'lazy' => s.tr('按需', 'Lazy'),
                                      _ => s.tr('自动', 'Auto'),
                                    },
                                    tone: StatusTone.neutral,
                                  ),
                                ],
                              ],
                            )
                          else ...<Widget>[
                            GlassSegmentedControl<String>(
                              key: ValueKey<String>('plugin-approval-${tool.name}'),
                              selected: tool.approval,
                              segments: <GlassSegment<String>>[
                                GlassSegment<String>(value: 'allow', label: s.tr('允许', 'Allow')),
                                GlassSegment<String>(value: 'ask', label: s.tr('询问', 'Ask')),
                                GlassSegment<String>(value: 'block', label: s.tr('禁止', 'Block')),
                              ],
                              onChanged: (v) {
                                if (!pending) unawaited(_updatePluginTool(tool, approval: v));
                              },
                            ),
                            if (_showLoadingMode) ...<Widget>[
                              const SizedBox(height: 6),
                              GlassSegmentedControl<String>(
                                key: ValueKey<String>('plugin-mode-${tool.name}'),
                                selected: tool.catalogMode,
                                segments: <GlassSegment<String>>[
                                  GlassSegment<String>(value: 'auto', label: s.tr('自动', 'Auto')),
                                  GlassSegment<String>(value: 'pin', label: s.tr('常驻', 'Pin')),
                                  GlassSegment<String>(value: 'lazy', label: s.tr('按需', 'Lazy')),
                                ],
                                onChanged: (v) {
                                  if (!pending) unawaited(_updatePluginTool(tool, catalogMode: v));
                                },
                              ),
                            ],
                          ],
                        ],
                      ),
                    );
                  }(),
                ],
            ],
          ),
        ),
      );
    }

    if (_pluginError != null) {
      widgets.add(ShellNotice(tone: NoticeTone.danger, message: _pluginError!));
    }

    // 3. Advanced block-by-ID section
    final knownIds = catalogIdentifierSet(groups);
    final customBlocked = _disabledToolIds.where((id) => !knownIds.contains(id)).toList(growable: false);
    widgets.add(
      GroupedSection(
        key: const ValueKey<String>('tools-advanced-section'),
        header: s.tr('高级', 'Advanced'),
        children: <Widget>[
          GroupedRow(
            key: const ValueKey<String>('tools-advanced-toggle'),
            title: s.tr('按工具标识禁用', 'Block by tool ID'),
            value: customBlocked.isEmpty ? null : '${customBlocked.length}',
            trailing: Icon(
              _advancedOpen ? BotSeatIcons.chevronDown : BotSeatIcons.chevronRight,
              size: 16,
              color: p.muted,
            ),
            onTap: () => setState(() => _advancedOpen = !_advancedOpen),
          ),
        ],
      ),
    );

    if (_advancedOpen) {
      widgets.add(
        ShellCard(
          key: const ValueKey<String>('tools-advanced-body'),
          child: Column(
            crossAxisAlignment: CrossAxisAlignment.stretch,
            children: <Widget>[
              Text(
                s.tr(
                  '输入内部工具标识（如 CALL_TOOL）以在所有机器人中禁用该工具。',
                  'Enter an internal tool identifier (e.g. CALL_TOOL) to block it across all bots.',
                ),
                style: theme.typography.caption,
              ),
              const SizedBox(height: 8),
              ShellTextField(
                controller: _customIdController,
                fieldKey: const ValueKey<String>('tools-advanced-input'),
                placeholder: 'CALL_TOOL',
                mono: true,
                onChanged: (_) {
                  if (_customIdError != null) setState(() => _customIdError = null);
                },
                onSubmitted: (_) => _addCustomBlockedId(),
              ),
              if (_customIdError != null) ...<Widget>[
                const SizedBox(height: 4),
                Text(_customIdError!, style: theme.typography.caption.copyWith(color: p.danger)),
              ],
              const SizedBox(height: 8),
              PrimaryActionPill(
                key: const ValueKey<String>('tools-advanced-add-btn'),
                label: s.tr('添加禁用标识', 'Block ID'),
                secondary: true,
                expand: true,
                onPressed: !_tasksLoaded ? null : _addCustomBlockedId,
              ),
              if (customBlocked.isNotEmpty) ...<Widget>[
                const SizedBox(height: 10),
                for (final id in customBlocked)
                  Padding(
                    padding: const EdgeInsets.symmetric(vertical: 4),
                    child: Row(
                      children: <Widget>[
                        Expanded(child: Text(id, style: theme.typography.mono.copyWith(fontSize: 13))),
                        InlineCapsuleButton(
                          key: ValueKey<String>('tools-advanced-remove-$id'),
                          label: s.tr('移除', 'Remove'),
                          onPressed: !_tasksLoaded
                              ? null
                              : () => unawaited(
                                    _applyTaskToolFields(
                                      graphicalAvailable: _graphicalAvailable,
                                      disabledToolIdentifiers: _disabledToolIds.where((x) => x != id).toList(),
                                    ),
                                  ),
                        ),
                      ],
                    ),
                  ),
              ],
            ],
          ),
        ),
      );
    }

    return widgets;
  }

  @override
  Widget build(BuildContext context) {
    final controller = AppScope.of(context);
    final s = S.of(context);
    final isEnterprise = controller.isEnterprise;
    final effectiveTab = isEnterprise ? ToolManagementSubTab.permissions : _subTab;

    return ShellPage(
      key: const ValueKey<String>('tool-management-screen'),
      title: s.tr('工具管理', 'Tool management'),
      children: <Widget>[
        if (!isEnterprise)
          Padding(
            padding: const EdgeInsets.fromLTRB(BotSeatMetrics.cardInset, 4, BotSeatMetrics.cardInset, 8),
            child: GlassSegmentedControl<ToolManagementSubTab>(
              key: const ValueKey<String>('tools-subtab-seg'),
              selected: effectiveTab,
              segments: <GlassSegment<ToolManagementSubTab>>[
                GlassSegment<ToolManagementSubTab>(
                  value: ToolManagementSubTab.providers,
                  label: s.tr('工具服务商', 'Tool providers'),
                ),
                GlassSegment<ToolManagementSubTab>(
                  value: ToolManagementSubTab.permissions,
                  label: s.tr('工具与权限', 'Tools & permissions'),
                ),
              ],
              onChanged: (next) => setState(() {
                _subTab = next;
                _activeWebTool = null;
              }),
            ),
          ),
        if (effectiveTab == ToolManagementSubTab.providers && !isEnterprise)
          ..._buildProvidersTab(context, controller)
        else
          ..._buildPermissionsTab(context, controller),
      ],
    );
  }
}
