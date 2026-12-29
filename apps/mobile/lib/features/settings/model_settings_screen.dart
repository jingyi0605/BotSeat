import 'dart:async';

import 'package:botseat_mobile/design_system/design_system.dart';
import 'package:botseat_mobile/features/settings/provider_logo.dart';
import 'package:botseat_mobile/features/settings/shell_kit.dart';
import 'package:botseat_mobile/l10n/app_strings.dart';
import 'package:botseat_mobile/live/live_backend_service.dart';
import 'package:botseat_mobile/router/app_routes.dart';
import 'package:botseat_mobile/state/app_state.dart';
import 'package:flutter/widgets.dart';

/// Five-level reasoning effort (极低 / 低 / 中 / 高 / 最高).
enum ReasoningEffort { minimal, low, medium, high, max }

extension ReasoningEffortX on ReasoningEffort {
  LocalizedText get label => switch (this) {
        ReasoningEffort.minimal => const LocalizedText('极低', 'Minimal'),
        ReasoningEffort.low => const LocalizedText('低', 'Low'),
        ReasoningEffort.medium => const LocalizedText('中', 'Medium'),
        ReasoningEffort.high => const LocalizedText('高', 'High'),
        ReasoningEffort.max => const LocalizedText('最高', 'Max'),
      };

  static ReasoningEffort parse(String? raw) => switch (raw?.trim().toLowerCase()) {
        'minimal' => ReasoningEffort.minimal,
        'low' => ReasoningEffort.low,
        'high' => ReasoningEffort.high,
        'max' || 'xhigh' => ReasoningEffort.max,
        _ => ReasoningEffort.medium,
      };
}

/// Error code rendered when model settings are opened in an enterprise space.
const String kEnterpriseModelManagedByHub = 'enterprise_model_managed_by_hub';

/// AI model settings (`/settings/models`, mockup 03-settings-detail.html).
class ModelSettingsScreen extends StatefulWidget {
  const ModelSettingsScreen({super.key});

  @override
  State<ModelSettingsScreen> createState() => _ModelSettingsScreenState();
}

enum _TestState { idle, running, ok, failed }

class _ModelSettingsScreenState extends State<ModelSettingsScreen> {
  ReasoningEffort _effort = ReasoningEffort.medium;
  String? _quickModel;
  final List<ModelProviderSummary> _added = <ModelProviderSummary>[];
  List<BotModelCatalogEntry> _catalog = const <BotModelCatalogEntry>[];
  bool _initialized = false;
  bool _loadingLive = false;
  bool _saving = false;
  String? _error;
  _TestState _test = _TestState.ok;
  int? _testLatencyMs;
  String? _testMessage;
  Timer? _testTimer;

  static const List<String> _previewModels = <String>[
    'Claude Opus 5.5',
    'Claude Sonnet 5.5',
    'Claude Haiku 5.5',
    'GPT-5.5',
    'Gemini 3 Pro',
    'DeepSeek V4',
  ];

  @override
  void didChangeDependencies() {
    super.didChangeDependencies();
    if (_initialized) return;
    _initialized = true;
    final controller = AppScope.of(context);
    _effort = ReasoningEffortX.parse(controller.settings.defaultReasoning);
    if (controller.isLive) {
      _test = _TestState.idle;
      final live = LiveBackendService.maybeOf(controller);
      if (live != null && controller.modelSettingsVisible) {
        unawaited(_refreshLive(controller, live));
      }
    }
  }

  Future<void> _refreshLive(AppController controller, LiveBackendService live) async {
    setState(() {
      _loadingLive = true;
      _error = null;
    });
    try {
      await live.refreshServerSettings();
      final catalog = await live.fetchInferenceCatalog(providerId: controller.settings.defaultProviderId);
      if (!mounted) return;
      setState(() {
        _catalog = catalog;
        _effort = ReasoningEffortX.parse(controller.settings.defaultReasoning);
      });
    } catch (err) {
      if (!mounted) return;
      setState(() => _error = err.toString());
    } finally {
      if (mounted) setState(() => _loadingLive = false);
    }
  }

  @override
  void dispose() {
    _testTimer?.cancel();
    super.dispose();
  }

  Future<void> _runTest(AppController controller, LiveBackendService? live) async {
    _testTimer?.cancel();
    if (!controller.isLive || live == null) {
      setState(() => _test = _TestState.running);
      _testTimer = Timer(const Duration(milliseconds: 600), () {
        if (mounted) setState(() => _test = _TestState.ok);
      });
      return;
    }
    setState(() {
      _test = _TestState.running;
      _testMessage = null;
      _testLatencyMs = null;
    });
    final settings = controller.settings;
    final res = await live.testInferenceConnection(
      providerId: settings.defaultProviderId,
      modelId: settings.defaultModel == '未配置' ? null : settings.defaultModel,
      reasoning: _effort.name,
    );
    if (!mounted) return;
    setState(() {
      _test = res.ok ? _TestState.ok : _TestState.failed;
      _testLatencyMs = res.latencyMs;
      _testMessage = res.message;
    });
  }

  Future<void> _saveInference(
    AppController controller,
    LiveBackendService live, {
    required String providerId,
    required String modelId,
    required ReasoningEffort reasoning,
  }) async {
    setState(() {
      _saving = true;
      _error = null;
    });
    try {
      await live.patchInferenceSettings(
        providerId: providerId,
        modelId: modelId,
        reasoning: reasoning.name,
      );
      if (!mounted) return;
      setState(() {
        _effort = ReasoningEffortX.parse(controller.settings.defaultReasoning);
        _test = _TestState.idle;
        _testLatencyMs = null;
        _testMessage = null;
      });
    } catch (err) {
      if (!mounted) return;
      setState(() => _error = err.toString());
    } finally {
      if (mounted) setState(() => _saving = false);
    }
  }

  ModelProviderSummary? _resolveActiveProvider(AppController controller, AppSettingsValues settings) {
    final pid = settings.defaultProviderId;
    if (pid != null && pid.isNotEmpty) {
      for (final p in controller.providers) {
        if (p.id == pid) return p;
      }
      for (final p in _added) {
        if (p.id == pid) return p;
      }
    }
    return null;
  }

  BotModelCatalogEntry? _resolveActiveCatalogEntry(AppSettingsValues settings) {
    final pid = settings.defaultProviderId;
    if (pid != null && pid.isNotEmpty) {
      for (final c in _catalog) {
        if (c.providerId == pid && c.modelId == settings.defaultModel) return c;
      }
      for (final c in _catalog) {
        if (c.providerId == pid) return c;
      }
    }
    for (final c in _catalog) {
      if (c.modelId == settings.defaultModel) return c;
    }
    return null;
  }

  String _resolveProviderDisplay(AppController controller, AppSettingsValues settings) {
    final active = _resolveActiveProvider(controller, settings);
    if (active != null) return active.name;
    final pid = settings.defaultProviderId;
    if (pid != null && pid.isNotEmpty) {
      for (final c in _catalog) {
        if (c.providerId == pid) return c.providerName;
      }
      return pid;
    }
    if (settings.defaultModel.isEmpty || settings.defaultModel == '未配置') {
      return controller.isLive ? '—' : 'Ollama';
    }
    return _providerOf(settings.defaultModel) ?? (controller.isLive ? '—' : 'Ollama');
  }

  @override
  Widget build(BuildContext context) {
    final controller = AppScope.of(context);
    final live = LiveBackendService.maybeOf(controller);
    final s = S.of(context);
    if (!controller.modelSettingsVisible) {
      return ShellPage(
        key: const ValueKey<String>('model-settings-blocked'),
        title: s.aiModels,
        children: <Widget>[EnterpriseModelBlockedNotice(enterpriseName: controller.enterpriseName)],
      );
    }
    final theme = BotSeatTheme.of(context);
    final p = theme.palette;
    final settings = controller.settings;
    final providers =
        controller.isLive ? controller.providers : <ModelProviderSummary>[...controller.providers, ..._added];
    final quick = _quickModel ?? settings.quickModel;
    final showQuickModel = !controller.isLive || quick.isNotEmpty;
    final activeProvider = _resolveActiveProvider(controller, settings);
    final activeCatalog = _resolveActiveCatalogEntry(settings);
    final providerDisplay = _resolveProviderDisplay(controller, settings);
    final quickProviderName = _providerOf(quick);

    final String testStatusLabel = switch (_test) {
      _TestState.idle => s.tr('尚未测试当前模型连通性', 'Not tested yet'),
      _TestState.running => s.tr('正在测试连通性…', 'Testing connectivity…'),
      _TestState.failed => (_testMessage != null && _testMessage!.isNotEmpty)
          ? s.tr('连通性测试失败 · $_testMessage', 'Test failed · $_testMessage')
          : s.tr('连通性测试失败', 'Connectivity test failed'),
      _TestState.ok => controller.isLive && _testLatencyMs != null
          ? s.tr('连通性正常 · $_testLatencyMs ms', 'Connection OK · $_testLatencyMs ms')
          : s.tr('上次连通性测试 · 312 ms · 正常', 'Last test · 312 ms · OK'),
    };

    return ShellPage(
      key: const ValueKey<String>('model-settings-screen'),
      title: s.aiModels,
      children: <Widget>[
        if (_error != null)
          ShellNotice(
            tone: NoticeTone.danger,
            message: _error!,
          ),
        ShellCard(
          key: const ValueKey<String>('model-hero'),
          child: Column(
            crossAxisAlignment: CrossAxisAlignment.stretch,
            children: <Widget>[
              Row(
                children: <Widget>[
                  ProviderMark(
                    name: providerDisplay,
                    providerId: activeProvider?.id ?? settings.defaultProviderId ?? activeCatalog?.providerId,
                    presetId: activeProvider?.presetId,
                    icon: activeProvider?.icon ?? activeCatalog?.providerIcon,
                    apiFormat: activeProvider?.apiFormat,
                    model: settings.defaultModel,
                    local: activeProvider?.local ?? false,
                    size: 40,
                  ),
                  const SizedBox(width: 10),
                  Expanded(
                    child: Column(
                      crossAxisAlignment: CrossAxisAlignment.start,
                      children: <Widget>[
                        Text(
                          settings.defaultModel,
                          key: const ValueKey<String>('model-default-name'),
                          style: theme.typography.rowTitle.copyWith(fontSize: 16.5),
                          maxLines: 1,
                          overflow: TextOverflow.ellipsis,
                        ),
                        const SizedBox(height: 2),
                        Text(
                          s.tr('$providerDisplay · 所有机器人的默认模型', '$providerDisplay · default for every bot'),
                          style: theme.typography.caption,
                          maxLines: 2,
                          overflow: TextOverflow.ellipsis,
                        ),
                      ],
                    ),
                  ),
                  InlineCapsuleButton(
                    key: const ValueKey<String>('model-change'),
                    label: _saving ? s.tr('保存中…', 'Saving…') : s.tr('更换', 'Change'),
                    onPressed: _saving ? null : () => _pickDefaultModel(context, controller, live),
                  ),
                ],
              ),
              const SizedBox(height: 10),
              Text(s.tr('推理强度', 'Reasoning effort'), style: theme.typography.groupHeader),
              GlassSegmentedControl<ReasoningEffort>(
                key: const ValueKey<String>('model-effort-seg'),
                selected: _effort,
                segments: <GlassSegment<ReasoningEffort>>[
                  for (final e in ReasoningEffort.values)
                    GlassSegment<ReasoningEffort>(value: e, label: s.text(e.label)),
                ],
                onChanged: (v) {
                  setState(() => _effort = v);
                  if (controller.isLive && live != null) {
                    final pid = settings.defaultProviderId ??
                        _catalog.where((c) => c.modelId == settings.defaultModel).firstOrNull?.providerId;
                    if (pid != null &&
                        pid.isNotEmpty &&
                        settings.defaultModel.isNotEmpty &&
                        settings.defaultModel != '未配置') {
                      unawaited(
                        _saveInference(
                          controller,
                          live,
                          providerId: pid,
                          modelId: settings.defaultModel,
                          reasoning: v,
                        ),
                      );
                    }
                  }
                },
              ),
              if (showQuickModel) ...<Widget>[
                const SizedBox(height: 4),
                Text.rich(
                  TextSpan(
                    text: s.tr('快速模型', 'Fast model'),
                    children: <InlineSpan>[
                      TextSpan(
                        text: s.tr(' · 用于摘要、标题与分类', ' · summaries, titles and classification'),
                        style: TextStyle(color: p.faint),
                      ),
                    ],
                  ),
                  style: theme.typography.groupHeader,
                ),
                const SizedBox(height: 6),
                GestureDetector(
                  key: const ValueKey<String>('model-fast'),
                  behavior: HitTestBehavior.opaque,
                  onTap: () => _pickPreviewModel(context, quick, (m) => setState(() => _quickModel = m)),
                  child: Container(
                    padding: const EdgeInsets.symmetric(horizontal: 11, vertical: 9),
                    decoration: BoxDecoration(color: p.surface, borderRadius: BorderRadius.circular(12)),
                    child: Row(
                      children: <Widget>[
                        ProviderMark(name: quickProviderName ?? '', model: quick, size: 26),
                        const SizedBox(width: 10),
                        Expanded(
                          child: Text(
                            quick,
                            style: theme.typography.rowTitle.copyWith(fontSize: 14),
                            maxLines: 1,
                            overflow: TextOverflow.ellipsis,
                          ),
                        ),
                        Icon(BotSeatIcons.chevronUpDown, size: 14, color: p.muted),
                      ],
                    ),
                  ),
                ),
              ],
              const SizedBox(height: 8),
              Row(
                children: <Widget>[
                  Container(
                    width: 6,
                    height: 6,
                    decoration: BoxDecoration(
                      color: switch (_test) {
                        _TestState.ok => p.okBright,
                        _TestState.failed => p.danger,
                        _ => p.faint,
                      },
                      shape: BoxShape.circle,
                    ),
                  ),
                  const SizedBox(width: 6),
                  Expanded(
                    child: Text(
                      testStatusLabel,
                      key: const ValueKey<String>('model-test-status'),
                      style: theme.typography.caption,
                      maxLines: 2,
                      overflow: TextOverflow.ellipsis,
                    ),
                  ),
                  InlineCapsuleButton(
                    key: const ValueKey<String>('model-test'),
                    label: s.tr('测试连接', 'Test'),
                    outlined: true,
                    onPressed: _test == _TestState.running ? null : () => _runTest(controller, live),
                  ),
                ],
              ),
            ],
          ),
        ),
        GroupedSection(
          key: const ValueKey<String>('model-providers'),
          header: s.tr('已连接的服务商（${providers.length}）', 'Connected providers (${providers.length})'),
          footer: s.tr('机器人可在“机器人设置”中改用专属模型；未设置时跟随这里的默认模型。',
              'Bots can override this in Bot settings; otherwise they follow the default here.'),
          children: <Widget>[
            if (providers.isEmpty)
              GroupedRow(
                title:
                    _loadingLive ? s.tr('正在加载服务商…', 'Loading providers…') : s.tr('暂未连接服务商', 'No providers connected'),
                subtitle: s.tr('点击下方按钮添加服务商', 'Tap below to connect a provider'),
              ),
            for (final provider in providers)
              GroupedRow(
                key: ValueKey<String>('provider-${provider.id}'),
                leading: ProviderMark(
                  name: provider.name,
                  providerId: provider.id,
                  presetId: provider.presetId,
                  icon: provider.icon,
                  apiFormat: provider.apiFormat,
                  size: 28,
                  local: provider.local,
                ),
                title: provider.local ? s.tr('本地模型 · ${provider.name}', 'Local · ${provider.name}') : provider.name,
                subtitle: s.text(provider.detail),
                trailing: provider.warning
                    ? StatusPill(label: s.tr('余额不足', 'Low balance'), tone: StatusTone.pendingDecision)
                    : null,
                showChevron: true,
                onTap: () => _showProvider(context, provider),
              ),
          ],
        ),
        const SizedBox(height: 12),
        Center(
          child: PrimaryActionPill(
            key: const ValueKey<String>('model-add-provider'),
            label: s.tr('添加服务商', 'Add provider'),
            icon: BotSeatIcons.plus,
            secondary: true,
            onPressed: () => _addProvider(context, controller, live),
          ),
        ),
        Padding(
          padding: const EdgeInsets.fromLTRB(26, 4, 26, 0),
          child: Text(
            s.tr('支持服务端提供的全部预设与自定义 OpenAI 兼容接口', 'All server presets plus custom OpenAI-compatible endpoints'),
            style: theme.typography.caption,
            textAlign: TextAlign.center,
          ),
        ),
      ],
    );
  }

  static String? _providerOf(String model) => inferProviderNameFromModel(model);

  Future<void> _pickDefaultModel(BuildContext context, AppController controller, LiveBackendService? live) async {
    if (!controller.isLive || live == null) {
      await _pickPreviewModel(context, controller.settings.defaultModel, (m) {
        controller.updateSettings((c) => c.copyWith(defaultModel: m));
      });
      return;
    }
    var catalog = _catalog;
    if (catalog.isEmpty) {
      catalog = await live.fetchInferenceCatalog(providerId: controller.settings.defaultProviderId);
      if (mounted) setState(() => _catalog = catalog);
    }
    if (!context.mounted) return;
    final s = S.of(context);
    final currentProvider = controller.settings.defaultProviderId;
    final currentModel = controller.settings.defaultModel;
    final picked = await showLiquidGlassSheet<BotModelCatalogEntry>(
      context: context,
      detents: const <double>[0.65, 0.92],
      builder: (sheetContext) {
        final p = BotSeatTheme.of(sheetContext).palette;
        return ShellSheetBody(
          title: s.tr('选择默认模型', 'Choose default model'),
          children: <Widget>[
            if (catalog.isEmpty)
              ShellNotice(
                message: s.tr('当前没有可用模型，请先添加并连接服务商。', 'No models available yet. Connect a provider first.'),
              )
            else
              GroupedSection(children: <Widget>[
                for (final entry in catalog)
                  Builder(builder: (context) {
                    final matched = controller.providers.where((pr) => pr.id == entry.providerId).firstOrNull;
                    return GroupedRow(
                      key: ValueKey<String>('model-option-${entry.providerId}-${entry.modelId}'),
                      leading: ProviderMark(
                        name: entry.providerName,
                        providerId: entry.providerId,
                        presetId: matched?.presetId,
                        icon: entry.providerIcon ?? matched?.icon,
                        apiFormat: matched?.apiFormat,
                        model: entry.modelId,
                        local: matched?.local ?? false,
                        size: 26,
                      ),
                      title: entry.modelName,
                      subtitle: entry.providerName,
                      trailing: entry.modelId == currentModel &&
                              (currentProvider == null || currentProvider == entry.providerId)
                          ? Icon(BotSeatIcons.check, size: 18, color: p.link)
                          : null,
                      onTap: () => Navigator.of(sheetContext).pop(entry),
                    );
                  }),
              ]),
          ],
        );
      },
    );
    if (picked != null && mounted) {
      await _saveInference(
        controller,
        live,
        providerId: picked.providerId,
        modelId: picked.modelId,
        reasoning: _effort,
      );
    }
  }

  Future<void> _pickPreviewModel(BuildContext context, String current, ValueChanged<String> onPick) async {
    final s = S.of(context);
    final picked = await showLiquidGlassSheet<String>(
      context: context,
      detents: const <double>[0.6, 0.9],
      builder: (sheetContext) {
        final p = BotSeatTheme.of(sheetContext).palette;
        return ShellSheetBody(
          title: s.tr('选择模型', 'Choose model'),
          children: <Widget>[
            GroupedSection(children: <Widget>[
              for (final m in _previewModels)
                GroupedRow(
                  key: ValueKey<String>('model-option-$m'),
                  leading: ProviderMark(name: _providerOf(m) ?? '', model: m, size: 26),
                  title: m,
                  subtitle: _providerOf(m),
                  trailing: m == current ? Icon(BotSeatIcons.check, size: 18, color: p.link) : null,
                  onTap: () => Navigator.of(sheetContext).pop(m),
                ),
            ]),
          ],
        );
      },
    );
    if (picked != null && mounted) onPick(picked);
  }

  Future<void> _showProvider(BuildContext context, ModelProviderSummary provider) {
    final s = S.of(context);
    return showLiquidGlassSheet<void>(
      context: context,
      detents: const <double>[0.5, 0.85],
      builder: (sheetContext) => ShellSheetBody(
        title: provider.name,
        subtitle: s.text(provider.detail),
        leading: ProviderMark(
          name: provider.name,
          providerId: provider.id,
          presetId: provider.presetId,
          icon: provider.icon,
          apiFormat: provider.apiFormat,
          size: 34,
          local: provider.local,
        ),
        children: <Widget>[
          if (provider.warning)
            ShellNotice(
              tone: NoticeTone.warning,
              message:
                  s.tr('余额不足，调用会失败。请前往服务商控制台充值。', 'Low balance — calls will fail. Top up in the provider console.'),
            ),
          GroupedSection(children: <Widget>[
            GroupedRow(title: s.tr('接入方式', 'Auth'), value: provider.local ? s.tr('本地地址', 'Local URL') : 'API Key'),
            GroupedRow(
                title: s.tr('状态', 'Status'),
                value: provider.warning ? s.tr('需要处理', 'Needs attention') : s.tr('连接正常', 'Healthy')),
          ]),
        ],
      ),
    );
  }

  Future<void> _addProvider(BuildContext context, AppController controller, LiveBackendService? live) async {
    final result = await showLiquidGlassSheet<Object>(
      context: context,
      detents: const <double>[0.75, 0.94],
      builder: (sheetContext) => const AddProviderSheet(),
    );
    if (!mounted || result == null) return;
    if (controller.isLive && live != null) {
      await _refreshLive(controller, live);
    } else if (result is ModelProviderSummary) {
      setState(() => _added.add(result));
    }
  }
}

/// Add provider sheet: preset chips, API key / base URL, add.
class AddProviderSheet extends StatefulWidget {
  const AddProviderSheet({super.key});

  @override
  State<AddProviderSheet> createState() => _AddProviderSheetState();
}

class _AddProviderSheetState extends State<AddProviderSheet> {
  static const List<String> presets = <String>[
    'Anthropic',
    'OpenAI',
    'Google Gemini',
    'DeepSeek',
    'Ollama',
    'OpenAI Compatible'
  ];
  String _preset = presets.first;
  final TextEditingController _name = TextEditingController();
  final TextEditingController _key = TextEditingController();
  final TextEditingController _baseUrl = TextEditingController();
  bool _submitting = false;
  String? _error;

  @override
  void dispose() {
    _name.dispose();
    _key.dispose();
    _baseUrl.dispose();
    super.dispose();
  }

  bool get _local => _preset == 'Ollama';
  bool get _custom => _preset == 'OpenAI Compatible';
  bool get _needsUrl => _local || _custom;
  bool get _valid => (_local || _key.text.trim().isNotEmpty) && (!_needsUrl || _baseUrl.text.trim().isNotEmpty);

  (String?, String?) _presetMapping() => switch (_preset) {
        'Anthropic' => ('anthropic', null),
        'OpenAI' => ('openai', null),
        'Google Gemini' => ('gemini-api', null),
        'DeepSeek' => ('deepseek-api', null),
        'Ollama' => ('ollama-local', null),
        _ => (null, 'openai-completions'),
      };

  Future<void> _submit() async {
    if (!_valid || _submitting) return;
    final controller = AppScope.of(context);
    final live = LiveBackendService.maybeOf(controller);
    if (!controller.isLive || live == null) {
      final (presetId, apiFormat) = _presetMapping();
      Navigator.of(context).pop(ModelProviderSummary(
        id: 'custom-${_preset.toLowerCase().replaceAll(' ', '-')}-${DateTime.now().microsecondsSinceEpoch}',
        name: _custom && _name.text.trim().isNotEmpty ? _name.text.trim() : _preset,
        detail: _local
            ? LocalizedText('本地 · ${displayHost(_baseUrl.text.trim())}', 'Local · ${displayHost(_baseUrl.text.trim())}')
            : const LocalizedText('API Key · 待测试', 'API Key · untested'),
        local: _local,
        presetId: presetId,
        apiFormat: apiFormat,
      ));
      return;
    }

    setState(() {
      _submitting = true;
      _error = null;
    });
    final (presetId, apiFormat) = _presetMapping();
    final providerName = _custom && _name.text.trim().isNotEmpty
        ? _name.text.trim()
        : (_custom ? displayHost(_baseUrl.text.trim()) : _preset);
    try {
      await live.addInferenceProvider(
        presetId: presetId,
        name: providerName,
        apiFormat: apiFormat,
        baseUrl: _needsUrl ? _baseUrl.text.trim() : null,
        apiKey: _local ? null : _key.text.trim(),
        noAuth: _local,
      );
      if (!mounted) return;
      playHaptic(HapticEffect.success);
      Navigator.of(context).pop(true);
    } catch (err) {
      if (!mounted) return;
      setState(() => _error = err.toString());
      playHaptic(HapticEffect.error);
    } finally {
      if (mounted) setState(() => _submitting = false);
    }
  }

  @override
  Widget build(BuildContext context) {
    final s = S.of(context);
    return ShellSheetBody(
      title: s.tr('添加服务商', 'Add provider'),
      actions: <Widget>[
        PrimaryActionPill(
          key: const ValueKey<String>('add-provider-confirm'),
          label: _submitting ? s.tr('正在添加…', 'Adding…') : s.add,
          expand: true,
          onPressed: _valid && !_submitting ? _submit : null,
        ),
      ],
      children: <Widget>[
        Padding(
          padding: const EdgeInsets.symmetric(horizontal: BotSeatMetrics.cardInset),
          child: Wrap(
            spacing: 6,
            children: <Widget>[
              for (final p in presets)
                ChipPill(
                  key: ValueKey<String>('preset-$p'),
                  label: p,
                  selected: p == _preset,
                  onTap: () => setState(() {
                    _preset = p;
                    _error = null;
                  }),
                ),
            ],
          ),
        ),
        if (_custom)
          ShellTextField(
            controller: _name,
            label: s.tr('服务商名称（可选）', 'Provider name (optional)'),
            placeholder: 'My Gateway',
            fieldKey: const ValueKey<String>('add-provider-name'),
            onChanged: (_) => setState(() {}),
          ),
        if (!_local)
          ShellTextField(
            controller: _key,
            label: 'API Key',
            placeholder: 'sk-…',
            obscureText: true,
            fieldKey: const ValueKey<String>('add-provider-key'),
            onChanged: (_) => setState(() {}),
          ),
        if (_needsUrl)
          ShellTextField(
            controller: _baseUrl,
            label: s.tr('接口地址', 'Base URL'),
            placeholder: _local ? 'http://192.168.1.8:11434' : 'https://api.example.com/v1',
            keyboardType: TextInputType.url,
            fieldKey: const ValueKey<String>('add-provider-url'),
            onChanged: (_) => setState(() {}),
          ),
        if (_error != null)
          ShellNotice(
            tone: NoticeTone.danger,
            message: _error!,
          ),
      ],
    );
  }
}

/// Provider brand mark backed by desktop-aligned SVG assets with a neutral fallback.
class ProviderMark extends StatelessWidget {
  const ProviderMark({
    super.key,
    required this.name,
    this.providerId,
    this.presetId,
    this.icon,
    this.apiFormat,
    this.model,
    this.size = 28,
    this.local = false,
  });

  final String name;
  final String? providerId;
  final String? presetId;
  final String? icon;
  final String? apiFormat;
  final String? model;
  final double size;
  final bool local;

  @override
  Widget build(BuildContext context) {
    return ProviderLogo(
      icon: icon,
      providerId: providerId,
      presetId: presetId,
      name: name,
      apiFormat: apiFormat,
      model: model,
      size: size,
      local: local,
    );
  }
}

/// Read-only notice shown instead of any model write UI in enterprise spaces.
class EnterpriseModelBlockedNotice extends StatelessWidget {
  const EnterpriseModelBlockedNotice({super.key, this.enterpriseName});

  final String? enterpriseName;

  @override
  Widget build(BuildContext context) {
    final s = S.of(context);
    final theme = BotSeatTheme.of(context);
    return Column(
      key: const ValueKey<String>(kEnterpriseModelManagedByHub),
      crossAxisAlignment: CrossAxisAlignment.stretch,
      children: <Widget>[
        const SizedBox(height: 24),
        Icon(BotSeatIcons.lock, size: 34, color: theme.palette.muted),
        const SizedBox(height: 10),
        Text(
          s.tr('AI 模型由企业统一提供', 'AI models are provided by your enterprise'),
          style: theme.typography.rowTitle.copyWith(fontSize: 16),
          textAlign: TextAlign.center,
        ),
        const SizedBox(height: 6),
        Padding(
          padding: const EdgeInsets.symmetric(horizontal: 32),
          child: Text(
            s.tr('${enterpriseName ?? '当前企业'}空间只使用 BotSeat Hub 统一提供的模型，不能添加或使用自定义模型。',
                '${enterpriseName ?? 'This enterprise'} only uses models provided by BotSeat Hub; custom models are not allowed.'),
            style: theme.typography.secondary,
            textAlign: TextAlign.center,
          ),
        ),
        const SizedBox(height: 6),
        Text(kEnterpriseModelManagedByHub,
            style: theme.typography.caption.copyWith(color: theme.palette.faint), textAlign: TextAlign.center),
        const SizedBox(height: 14),
        Center(
          child: PrimaryActionPill(
            label: s.tr('查看我的 Token 用量', 'View my token usage'),
            secondary: true,
            onPressed: () => Navigator.of(context).pushReplacementNamed(AppRoutes.settingsTokenUsage),
          ),
        ),
      ],
    );
  }
}
