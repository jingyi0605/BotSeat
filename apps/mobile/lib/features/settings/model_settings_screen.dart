import 'dart:async';

import 'package:botseat_mobile/design_system/design_system.dart';
import 'package:botseat_mobile/features/settings/shell_kit.dart';
import 'package:botseat_mobile/l10n/app_strings.dart';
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
}

/// Error code rendered when model settings are opened in an enterprise space.
const String kEnterpriseModelManagedByHub = 'enterprise_model_managed_by_hub';

/// AI model settings (`/settings/models`, mockup 03-settings-detail.html).
class ModelSettingsScreen extends StatefulWidget {
  const ModelSettingsScreen({super.key});

  @override
  State<ModelSettingsScreen> createState() => _ModelSettingsScreenState();
}

enum _TestState { running, ok, failed }

class _ModelSettingsScreenState extends State<ModelSettingsScreen> {
  ReasoningEffort _effort = ReasoningEffort.medium;
  String? _quickModel;
  final List<ModelProviderSummary> _added = <ModelProviderSummary>[];
  _TestState _test = _TestState.ok;
  Timer? _testTimer;

  static const List<String> _models = <String>[
    'Claude Opus 5.5',
    'Claude Sonnet 5.5',
    'Claude Haiku 5.5',
    'GPT-5.5',
    'Gemini 3 Pro',
    'DeepSeek V4',
  ];

  @override
  void dispose() {
    _testTimer?.cancel();
    super.dispose();
  }

  void _runTest() {
    _testTimer?.cancel();
    setState(() => _test = _TestState.running);
    _testTimer = Timer(const Duration(milliseconds: 600), () {
      if (mounted) setState(() => _test = _TestState.ok);
    });
  }

  @override
  Widget build(BuildContext context) {
    final controller = AppScope.of(context);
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
    final providers = <ModelProviderSummary>[...controller.providers, ..._added];
    final quick = _quickModel ?? settings.quickModel;

    return ShellPage(
      key: const ValueKey<String>('model-settings-screen'),
      title: s.aiModels,
      children: <Widget>[
        ShellCard(
          key: const ValueKey<String>('model-hero'),
          child: Column(
            crossAxisAlignment: CrossAxisAlignment.stretch,
            children: <Widget>[
              Row(
                children: <Widget>[
                  ProviderMark(name: _providerOf(settings.defaultModel), size: 40),
                  const SizedBox(width: 10),
                  Expanded(
                    child: Column(
                      crossAxisAlignment: CrossAxisAlignment.start,
                      children: <Widget>[
                        Text(settings.defaultModel,
                            key: const ValueKey<String>('model-default-name'), style: theme.typography.rowTitle.copyWith(fontSize: 16.5)),
                        const SizedBox(height: 2),
                        Text(
                          s.tr('${_providerOf(settings.defaultModel)} · 所有机器人的默认模型',
                              '${_providerOf(settings.defaultModel)} · default for every bot'),
                          style: theme.typography.caption,
                        ),
                      ],
                    ),
                  ),
                  InlineCapsuleButton(
                    key: const ValueKey<String>('model-change'),
                    label: s.tr('更换', 'Change'),
                    onPressed: () => _pickModel(context, controller, settings.defaultModel, (m) {
                      controller.updateSettings((c) => c.copyWith(defaultModel: m));
                    }),
                  ),
                ],
              ),
              const SizedBox(height: 10),
              Text(s.tr('推理强度', 'Reasoning effort'), style: theme.typography.groupHeader),
              GlassSegmentedControl<ReasoningEffort>(
                key: const ValueKey<String>('model-effort-seg'),
                selected: _effort,
                segments: <GlassSegment<ReasoningEffort>>[
                  for (final e in ReasoningEffort.values) GlassSegment<ReasoningEffort>(value: e, label: s.text(e.label)),
                ],
                onChanged: (v) => setState(() => _effort = v),
              ),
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
                onTap: () => _pickModel(context, controller, quick, (m) => setState(() => _quickModel = m)),
                child: Container(
                  padding: const EdgeInsets.symmetric(horizontal: 11, vertical: 9),
                  decoration: BoxDecoration(color: p.surface, borderRadius: BorderRadius.circular(12)),
                  child: Row(
                    children: <Widget>[
                      ProviderMark(name: _providerOf(quick), size: 26),
                      const SizedBox(width: 10),
                      Expanded(child: Text(quick, style: theme.typography.rowTitle.copyWith(fontSize: 14))),
                      Icon(BotSeatIcons.chevronUpDown, size: 14, color: p.muted),
                    ],
                  ),
                ),
              ),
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
                      switch (_test) {
                        _TestState.running => s.tr('正在测试连通性…', 'Testing connectivity…'),
                        _TestState.failed => s.tr('连通性测试失败', 'Connectivity test failed'),
                        _ => s.tr('上次连通性测试 · 312 ms · 正常', 'Last test · 312 ms · OK'),
                      },
                      key: const ValueKey<String>('model-test-status'),
                      style: theme.typography.caption,
                    ),
                  ),
                  InlineCapsuleButton(
                    key: const ValueKey<String>('model-test'),
                    label: s.tr('测试连接', 'Test'),
                    outlined: true,
                    onPressed: _test == _TestState.running ? null : _runTest,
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
            for (final provider in providers)
              GroupedRow(
                key: ValueKey<String>('provider-${provider.id}'),
                leading: ProviderMark(name: provider.name, size: 28, local: provider.local),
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
            onPressed: () => _addProvider(context),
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

  static String _providerOf(String model) {
    final m = model.toLowerCase();
    if (m.contains('claude')) return 'Anthropic';
    if (m.contains('gpt')) return 'OpenAI';
    if (m.contains('gemini')) return 'Google';
    if (m.contains('deepseek')) return 'DeepSeek';
    return 'Ollama';
  }

  Future<void> _pickModel(BuildContext context, AppController controller, String current, ValueChanged<String> onPick) async {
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
              for (final m in _models)
                GroupedRow(
                  key: ValueKey<String>('model-option-$m'),
                  leading: ProviderMark(name: _providerOf(m), size: 26),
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
        leading: ProviderMark(name: provider.name, size: 34, local: provider.local),
        children: <Widget>[
          if (provider.warning)
            ShellNotice(
              tone: NoticeTone.warning,
              message: s.tr('余额不足，调用会失败。请前往服务商控制台充值。', 'Low balance — calls will fail. Top up in the provider console.'),
            ),
          GroupedSection(children: <Widget>[
            GroupedRow(title: s.tr('接入方式', 'Auth'), value: provider.local ? s.tr('本地地址', 'Local URL') : 'API Key'),
            GroupedRow(title: s.tr('状态', 'Status'), value: provider.warning ? s.tr('需要处理', 'Needs attention') : s.tr('连接正常', 'Healthy')),
          ]),
        ],
      ),
    );
  }

  Future<void> _addProvider(BuildContext context) async {
    final added = await showLiquidGlassSheet<ModelProviderSummary>(
      context: context,
      detents: const <double>[0.72, 0.94],
      builder: (sheetContext) => const AddProviderSheet(),
    );
    if (added != null && mounted) setState(() => _added.add(added));
  }
}

/// Add provider sheet: preset chips, API key / base URL, add.
class AddProviderSheet extends StatefulWidget {
  const AddProviderSheet({super.key});

  @override
  State<AddProviderSheet> createState() => _AddProviderSheetState();
}

class _AddProviderSheetState extends State<AddProviderSheet> {
  static const List<String> presets = <String>['Anthropic', 'OpenAI', 'Google Gemini', 'DeepSeek', 'Ollama', 'OpenAI Compatible'];
  String _preset = presets.first;
  final TextEditingController _key = TextEditingController();
  final TextEditingController _baseUrl = TextEditingController();

  @override
  void dispose() {
    _key.dispose();
    _baseUrl.dispose();
    super.dispose();
  }

  bool get _local => _preset == 'Ollama';
  bool get _needsUrl => _local || _preset == 'OpenAI Compatible';
  bool get _valid => (_local || _key.text.trim().isNotEmpty) && (!_needsUrl || _baseUrl.text.trim().isNotEmpty);

  @override
  Widget build(BuildContext context) {
    final s = S.of(context);
    return ShellSheetBody(
      title: s.tr('添加服务商', 'Add provider'),
      actions: <Widget>[
        PrimaryActionPill(
          key: const ValueKey<String>('add-provider-confirm'),
          label: s.add,
          expand: true,
          onPressed: _valid
              ? () => Navigator.of(context).pop(ModelProviderSummary(
                    id: 'custom-${_preset.toLowerCase().replaceAll(' ', '-')}-${DateTime.now().microsecondsSinceEpoch}',
                    name: _preset,
                    detail: _local
                        ? LocalizedText('本地 · ${displayHost(_baseUrl.text.trim())}', 'Local · ${displayHost(_baseUrl.text.trim())}')
                        : const LocalizedText('API Key · 待测试', 'API Key · untested'),
                    local: _local,
                  ))
              : null,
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
                  onTap: () => setState(() => _preset = p),
                ),
            ],
          ),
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
      ],
    );
  }
}

/// Square provider monogram ("A", "O", "G", "D") or a CPU glyph for local.
class ProviderMark extends StatelessWidget {
  const ProviderMark({super.key, required this.name, this.size = 28, this.local = false});

  final String name;
  final double size;
  final bool local;

  static List<Color> gradientFor(String name) {
    final n = name.toLowerCase();
    if (n.contains('anthropic')) return const <Color>[Color(0xFFD97757), Color(0xFFB4532F)];
    if (n.contains('openai')) return const <Color>[Color(0xFF3A3A3C), Color(0xFF111111)];
    if (n.contains('google') || n.contains('gemini')) return const <Color>[Color(0xFF4285F4), Color(0xFF1A56C4)];
    if (n.contains('deepseek')) return const <Color>[Color(0xFF5B7CFA), Color(0xFF3451D1)];
    return const <Color>[Color(0xFF9A9AA3), Color(0xFF5E5E66)];
  }

  @override
  Widget build(BuildContext context) {
    final isLocal = local || name.toLowerCase().contains('ollama');
    return Container(
      width: size,
      height: size,
      alignment: Alignment.center,
      decoration: BoxDecoration(
        gradient: LinearGradient(begin: Alignment.topLeft, end: Alignment.bottomRight, colors: gradientFor(name)),
        borderRadius: BorderRadius.circular(size * 0.28),
      ),
      child: isLocal
          ? Icon(BotSeatIcons.cpu, size: size * 0.52, color: const Color(0xFFFFFFFF))
          : Text(
              name.isEmpty ? '?' : name.substring(0, 1).toUpperCase(),
              style: BotSeatTheme.of(context).typography.rowTitle.copyWith(color: const Color(0xFFFFFFFF), fontSize: size * 0.46),
            ),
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
        Text(kEnterpriseModelManagedByHub, style: theme.typography.caption.copyWith(color: theme.palette.faint), textAlign: TextAlign.center),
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
