import 'dart:async';

import 'package:botseat_mobile/design_system/design_system.dart';
import 'package:botseat_mobile/features/settings/model_settings_screen.dart';
import 'package:botseat_mobile/features/settings/shell_kit.dart';
import 'package:botseat_mobile/l10n/app_strings.dart';
import 'package:botseat_mobile/live/live_backend_service.dart';
import 'package:botseat_mobile/state/app_state.dart';
import 'package:flutter/widgets.dart';

/// Connected provider that supports image generation.
class ImageProviderOption {
  const ImageProviderOption({
    required this.id,
    required this.displayName,
    this.apiFormat = '',
  });

  final String id;
  final String displayName;
  final String apiFormat;

  factory ImageProviderOption.fromJson(Map<dynamic, dynamic> json) {
    final id = (json['id'] ?? '').toString();
    final name = (json['displayName'] ?? id).toString();
    return ImageProviderOption(
      id: id,
      displayName: name.isEmpty ? id : name,
      apiFormat: (json['apiFormat'] ?? '').toString(),
    );
  }
}

/// Discovered image model entry returned by `/api/v0/server-settings/image-generation/models`.
class ImageCandidateModel {
  const ImageCandidateModel({
    required this.id,
    required this.name,
    this.textToImage = true,
    this.editing = true,
    this.likelyImage = true,
  });

  final String id;
  final String name;
  final bool textToImage;
  final bool editing;
  final bool likelyImage;

  factory ImageCandidateModel.fromJson(Map<dynamic, dynamic> json) {
    final id = (json['id'] ?? '').toString();
    final name = (json['name'] ?? id).toString();
    return ImageCandidateModel(
      id: id,
      name: name.isEmpty ? id : name,
      textToImage: json['textToImage'] != false,
      editing: json['editing'] != false,
      likelyImage: json['likelyImage'] != false,
    );
  }
}

enum _ModelsLoadStatus { loading, loaded, error }

class _ProviderModelsState {
  const _ProviderModelsState({
    required this.status,
    this.models = const <ImageCandidateModel>[],
    this.error,
  });

  final _ModelsLoadStatus status;
  final List<ImageCandidateModel> models;
  final String? error;
}

/// Backend gateway for [ImageGenerationScreen], injectable for widget tests.
abstract class ImageGenerationGateway {
  Future<Map<String, dynamic>?> fetchSettings();

  Future<Map<String, dynamic>?> saveSettings({
    required bool enabled,
    Map<String, Object?>? model,
    Map<String, Object?>? editModel,
    int? maxCallsPerTurn,
  });

  Future<List<Map<String, dynamic>>> fetchModels(String providerId);

  Future<Map<String, dynamic>?> testModel({
    required String providerId,
    required String modelId,
    required String mode,
  });
}

class _LiveImageGenerationGateway implements ImageGenerationGateway {
  const _LiveImageGenerationGateway(this._live);

  final LiveBackendService _live;

  @override
  Future<Map<String, dynamic>?> fetchSettings() => _live.fetchImageGenerationSettings();

  @override
  Future<Map<String, dynamic>?> saveSettings({
    required bool enabled,
    Map<String, Object?>? model,
    Map<String, Object?>? editModel,
    int? maxCallsPerTurn,
  }) =>
      _live.putImageGenerationSettings(
        enabled: enabled,
        model: model,
        editModel: editModel,
        maxCallsPerTurn: maxCallsPerTurn,
      );

  @override
  Future<List<Map<String, dynamic>>> fetchModels(String providerId) => _live.fetchImageGenerationModels(providerId);

  @override
  Future<Map<String, dynamic>?> testModel({
    required String providerId,
    required String modelId,
    required String mode,
  }) =>
      _live.testImageGeneration(providerId: providerId, modelId: modelId, mode: mode);
}

const String _kCustomModelSentinel = '__custom__';

/// Complete image generation settings page (`/settings/image-generation`).
class ImageGenerationScreen extends StatefulWidget {
  const ImageGenerationScreen({super.key, this.gateway});

  /// Optional test gateway override. When null, uses [LiveBackendService] in live mode.
  final ImageGenerationGateway? gateway;

  @override
  State<ImageGenerationScreen> createState() => _ImageGenerationScreenState();
}

class _ImageGenerationScreenState extends State<ImageGenerationScreen> {
  final TextEditingController _modelController = TextEditingController();
  final TextEditingController _editModelController = TextEditingController();
  final TextEditingController _maxCallsController = TextEditingController();

  bool _loaded = false;
  bool _loading = false;
  bool _saving = false;
  String? _testingMode;
  String? _error;
  String? _feedback;
  bool _feedbackOk = true;

  bool _enabled = false;
  String _providerId = '';
  bool _customGenModelMode = false;
  bool _useSeparateEdit = false;
  String _editProviderId = '';
  bool _customEditModelMode = false;
  bool _hasSavedModel = false;
  String _savedProviderId = '';
  String _savedModelId = '';
  String _savedEditProviderId = '';
  String _savedEditModelId = '';
  List<ImageProviderOption> _providers = const <ImageProviderOption>[];
  final Map<String, _ProviderModelsState> _modelsState = <String, _ProviderModelsState>{};

  static const List<ImageProviderOption> _previewProviders = <ImageProviderOption>[
    ImageProviderOption(id: 'openai', displayName: 'OpenAI', apiFormat: 'openai-responses'),
    ImageProviderOption(id: 'openrouter', displayName: 'OpenRouter', apiFormat: 'openai-completions'),
  ];

  static const Map<String, List<ImageCandidateModel>> _previewModels = <String, List<ImageCandidateModel>>{
    'openai': <ImageCandidateModel>[
      ImageCandidateModel(id: 'gpt-image-1', name: 'GPT Image 1'),
      ImageCandidateModel(id: 'gpt-image-1-mini', name: 'GPT Image 1 Mini'),
    ],
    'openrouter': <ImageCandidateModel>[
      ImageCandidateModel(id: 'black-forest-labs/flux.2-pro', name: 'FLUX.2 Pro'),
      ImageCandidateModel(id: 'openai/gpt-image-1', name: 'GPT Image 1'),
    ],
  };

  ImageGenerationGateway? _resolveGateway(AppController controller) {
    if (widget.gateway != null) return widget.gateway;
    final live = LiveBackendService.maybeOf(controller);
    if (controller.isLive && live != null) return _LiveImageGenerationGateway(live);
    return null;
  }

  @override
  void didChangeDependencies() {
    super.didChangeDependencies();
    if (_loaded) return;
    _loaded = true;
    final controller = AppScope.of(context);
    if (!controller.modelSettingsVisible) return;
    final gw = _resolveGateway(controller);
    if (gw != null) {
      unawaited(_fetch(gw));
    } else {
      _providers = _previewProviders;
      _enabled = controller.settings.imageGenerationEnabled;
      _providerId = _previewProviders.first.id;
      _editProviderId = _previewProviders.first.id;
      _modelController.text = controller.settings.imageGenerationModelLabel ?? 'gpt-image-1';
      _hasSavedModel = _modelController.text.isNotEmpty;
      _maxCallsController.text = '4';
      for (final entry in _previewModels.entries) {
        _modelsState[entry.key] = _ProviderModelsState(status: _ModelsLoadStatus.loaded, models: entry.value);
      }
    }
  }

  @override
  void dispose() {
    _modelController.dispose();
    _editModelController.dispose();
    _maxCallsController.dispose();
    super.dispose();
  }

  void _applyServerData(Map<String, dynamic> data, {bool updateProviders = true}) {
    if (updateProviders && data['providers'] is List) {
      _providers = (data['providers'] as List)
          .whereType<Map>()
          .map(ImageProviderOption.fromJson)
          .where((p) => p.id.isNotEmpty)
          .toList(growable: false);
    }
    final modelMap = data['model'] is Map ? data['model'] as Map : null;
    final editMap = data['editModel'] is Map ? data['editModel'] as Map : null;
    final savedProvider = modelMap?['providerId']?.toString() ?? '';
    final savedModel = modelMap?['modelId']?.toString() ?? '';
    final savedEditProvider = editMap?['providerId']?.toString() ?? '';
    final savedEditModel = editMap?['modelId']?.toString() ?? '';
    final maxCalls = (data['maxCallsPerTurn'] as num?)?.toInt();

    _savedProviderId = savedProvider;
    _savedModelId = savedModel;
    _savedEditProviderId = savedEditProvider;
    _savedEditModelId = savedEditModel;
    _hasSavedModel = savedProvider.isNotEmpty && savedModel.isNotEmpty;
    _enabled = data['enabled'] is bool ? data['enabled'] == true : _hasSavedModel;
    _providerId = savedProvider.isNotEmpty ? savedProvider : (_providers.isNotEmpty ? _providers.first.id : '');
    _modelController.text = savedModel;
    _useSeparateEdit = savedEditProvider.isNotEmpty && savedEditModel.isNotEmpty;
    _editProviderId = savedEditProvider.isNotEmpty ? savedEditProvider : _providerId;
    _editModelController.text = savedEditModel;
    _maxCallsController.text = maxCalls != null ? '$maxCalls' : '';
  }

  Future<void> _fetchModelsFor(String providerId, {bool force = false}) async {
    if (providerId.isEmpty) return;
    if (!force && _modelsState.containsKey(providerId)) return;
    final controller = AppScope.read(context);
    final gw = _resolveGateway(controller);
    if (gw == null) {
      setState(() {
        _modelsState[providerId] = _ProviderModelsState(
          status: _ModelsLoadStatus.loaded,
          models: _previewModels[providerId] ?? const <ImageCandidateModel>[],
        );
      });
      return;
    }

    final existingModels = _modelsState[providerId]?.models ?? const <ImageCandidateModel>[];
    setState(() {
      _modelsState[providerId] = _ProviderModelsState(
        status: _ModelsLoadStatus.loading,
        models: existingModels,
      );
    });
    try {
      final raw = await gw.fetchModels(providerId);
      final models = raw.map(ImageCandidateModel.fromJson).where((m) => m.id.isNotEmpty).toList(growable: false);
      if (!mounted) return;
      setState(() {
        _modelsState[providerId] = _ProviderModelsState(
          status: _ModelsLoadStatus.loaded,
          models: models,
        );
      });
    } catch (err) {
      if (!mounted) return;
      setState(() {
        _modelsState[providerId] = _ProviderModelsState(
          status: _ModelsLoadStatus.error,
          models: existingModels,
          error: FfiSignInDelegate.formatMobileError(err),
        );
      });
    }
  }

  Future<void> _fetch(ImageGenerationGateway gw) async {
    setState(() {
      _loading = true;
      _error = null;
    });
    try {
      final data = await gw.fetchSettings();
      if (!mounted) return;
      setState(() {
        if (data != null) _applyServerData(data);
        _loading = false;
      });
      if (_providerId.isNotEmpty) {
        unawaited(_fetchModelsFor(_providerId));
      }
      if (_useSeparateEdit && _editProviderId.isNotEmpty && _editProviderId != _providerId) {
        unawaited(_fetchModelsFor(_editProviderId));
      }
    } catch (err) {
      if (!mounted) return;
      setState(() {
        _loading = false;
        _error = FfiSignInDelegate.formatMobileError(err);
      });
    }
  }

  String _providerDisplayName(String id) {
    if (id.isEmpty) return '';
    for (final p in _providers) {
      if (p.id == id) return p.displayName;
    }
    return id;
  }

  String _modelDisplayLabel(String providerId, String modelId) {
    if (modelId.isEmpty) return '';
    final models = _modelsState[providerId]?.models ?? const <ImageCandidateModel>[];
    for (final m in models) {
      if (m.id == modelId) return m.name.isNotEmpty ? m.name : m.id;
    }
    return modelId;
  }

  ({bool ok, int? value}) _parseMaxCalls() {
    final trimmed = _maxCallsController.text.trim();
    if (trimmed.isEmpty) return (ok: true, value: null);
    final parsed = int.tryParse(trimmed);
    if (parsed == null || parsed < 1 || parsed > 100) return (ok: false, value: null);
    return (ok: true, value: parsed);
  }

  Future<void> _persist({bool clear = false, bool? enabledOverride}) async {
    final controller = AppScope.read(context);
    final s = S.of(context);
    final gw = _resolveGateway(controller);
    if (_saving) return;

    final nextEnabled = clear ? false : (enabledOverride ?? _enabled);
    final parsedMax = _parseMaxCalls();
    if (!parsedMax.ok) {
      setState(() {
        _error = s.tr(
          '单轮最大生图次数须为 1 到 100 的整数，或留空表示不限。',
          'Max calls per turn must be 1–100 or empty for no cap.',
        );
        _feedback = null;
      });
      return;
    }

    final genModelId = _modelController.text.trim();
    final model = !clear && _providerId.isNotEmpty && genModelId.isNotEmpty
        ? <String, Object?>{'providerId': _providerId, 'modelId': genModelId}
        : null;
    if (!clear && nextEnabled && model == null) {
      setState(() {
        _error = s.tr('请先选择服务商并选择生图模型。', 'Choose a provider and select a generation model first.');
        _feedback = null;
      });
      return;
    }

    final editModelId = _editModelController.text.trim();
    final editModel = model != null && _useSeparateEdit && _editProviderId.isNotEmpty && editModelId.isNotEmpty
        ? <String, Object?>{'providerId': _editProviderId, 'modelId': editModelId}
        : null;

    if (gw == null) {
      setState(() {
        _error = null;
        _enabled = nextEnabled;
        if (clear) {
          _modelController.clear();
          _editModelController.clear();
          _customGenModelMode = false;
          _useSeparateEdit = false;
          _customEditModelMode = false;
          _hasSavedModel = false;
        } else {
          _hasSavedModel = model != null;
        }
        _feedbackOk = true;
        _feedback = s.tr('已保存', 'Saved');
      });
      controller.updateSettings(
        (cur) => cur.copyWith(
          imageGenerationEnabled: nextEnabled,
          imageGenerationModelLabel: model == null ? null : genModelId,
          clearImageGenerationModelLabel: model == null,
        ),
      );
      return;
    }

    setState(() {
      _saving = true;
      _error = null;
      _feedback = null;
    });
    try {
      final saved = await gw.saveSettings(
        enabled: nextEnabled,
        model: model,
        editModel: editModel,
        maxCallsPerTurn: parsedMax.value,
      );
      if (!mounted) return;
      setState(() {
        if (saved != null) {
          _applyServerData(saved, updateProviders: saved['providers'] is List);
        } else {
          _enabled = nextEnabled;
          if (clear) {
            _modelController.clear();
            _editModelController.clear();
            _useSeparateEdit = false;
            _hasSavedModel = false;
          } else {
            _hasSavedModel = model != null;
          }
        }
        if (clear) {
          _customGenModelMode = false;
          _customEditModelMode = false;
        }
        _saving = false;
        _feedbackOk = true;
        _feedback = s.tr('已保存', 'Saved');
      });
      final label = _modelController.text.trim();
      controller.updateSettings(
        (cur) => cur.copyWith(
          imageGenerationEnabled: _enabled,
          imageGenerationModelLabel: label.isEmpty ? null : label,
          clearImageGenerationModelLabel: label.isEmpty,
        ),
      );
    } catch (err) {
      if (!mounted) return;
      setState(() {
        _saving = false;
        _error = FfiSignInDelegate.formatMobileError(err);
      });
    }
  }

  void _onToggleEnabled(bool value) {
    setState(() {
      _enabled = value;
      _error = null;
      _feedback = null;
    });
    final hasModel = _providerId.isNotEmpty && _modelController.text.trim().isNotEmpty;
    if (!value && (hasModel || _hasSavedModel)) {
      unawaited(_persist(enabledOverride: false));
    } else if (value && hasModel) {
      unawaited(_persist(enabledOverride: true));
    }
  }

  Future<void> _runTest(String mode) async {
    final controller = AppScope.read(context);
    final s = S.of(context);
    final gw = _resolveGateway(controller);
    final isEdit = mode == 'edit';
    final targetProvider =
        isEdit && _useSeparateEdit && _editProviderId.isNotEmpty && _editModelController.text.trim().isNotEmpty
            ? _editProviderId
            : _providerId;
    final targetModel =
        isEdit && _useSeparateEdit && _editProviderId.isNotEmpty && _editModelController.text.trim().isNotEmpty
            ? _editModelController.text.trim()
            : _modelController.text.trim();
    if (targetProvider.isEmpty || targetModel.isEmpty || _testingMode != null) return;

    if (gw == null) {
      setState(() {
        _error = null;
        _feedbackOk = true;
        _feedback = s.tr('测试通过 · 420 ms', 'Verified · 420 ms');
      });
      return;
    }

    setState(() {
      _testingMode = mode;
      _error = null;
      _feedback = null;
    });
    try {
      final res = await gw.testModel(providerId: targetProvider, modelId: targetModel, mode: mode);
      if (!mounted) return;
      final ok = res?['ok'] == true;
      final durationMs = (res?['durationMs'] as num?)?.toInt();
      final msg = res?['message']?.toString() ?? '';
      setState(() {
        _testingMode = null;
        _feedbackOk = ok;
        _feedback = ok
            ? (durationMs != null
                ? s.tr('测试通过 · $durationMs ms', 'Verified · $durationMs ms')
                : s.tr('测试通过', 'Verified'))
            : (msg.isNotEmpty ? msg : s.tr('测试失败', 'Test failed'));
      });
    } catch (err) {
      if (!mounted) return;
      setState(() {
        _testingMode = null;
        _feedbackOk = false;
        _feedback = FfiSignInDelegate.formatMobileError(err);
      });
    }
  }

  Future<void> _pickProvider({required bool forEdit}) async {
    final s = S.of(context);
    final p = BotSeatTheme.of(context).palette;
    if (_providers.isEmpty) return;
    final current = forEdit ? _editProviderId : _providerId;
    final picked = await showLiquidGlassSheet<String>(
      context: context,
      detents: const <double>[0.52, 0.78],
      builder: (sheetContext) => ShellSheetBody(
        title: forEdit ? s.tr('选择修图服务商', 'Choose edit provider') : s.tr('选择生图服务商', 'Choose generation provider'),
        children: <Widget>[
          GroupedSection(
            children: <Widget>[
              for (final prov in _providers)
                GroupedRow(
                  key: ValueKey<String>('image-gen-provider-option-${prov.id}'),
                  title: prov.displayName,
                  subtitle: prov.apiFormat.isEmpty ? null : prov.apiFormat,
                  trailing: prov.id == current ? Icon(BotSeatIcons.check, size: 18, color: p.link) : null,
                  onTap: () => Navigator.of(sheetContext).pop(prov.id),
                ),
            ],
          ),
        ],
      ),
    );
    if (!mounted || picked == null) return;
    setState(() {
      if (forEdit) {
        _editProviderId = picked;
        _customEditModelMode = false;
        _editModelController.text = picked == _savedEditProviderId ? _savedEditModelId : '';
      } else {
        _providerId = picked;
        _customGenModelMode = false;
        _modelController.text = picked == _savedProviderId ? _savedModelId : '';
        if (!_useSeparateEdit || _editProviderId.isEmpty) {
          _editProviderId = picked;
          _customEditModelMode = false;
        }
      }
      _error = null;
      _feedback = null;
    });
    unawaited(_fetchModelsFor(picked));
  }

  Future<void> _openModelPicker({required bool forEdit}) async {
    final providerId = forEdit ? _editProviderId : _providerId;
    if (providerId.isEmpty) return;
    if (!_modelsState.containsKey(providerId)) {
      await _fetchModelsFor(providerId);
    }
    if (!mounted) return;
    final current = (forEdit ? _editModelController.text : _modelController.text).trim();
    final state = _modelsState[providerId];
    final rawModels = state?.models ?? const <ImageCandidateModel>[];
    final ordered = forEdit
        ? <ImageCandidateModel>[
            ...rawModels.where((m) => m.editing),
            ...rawModels.where((m) => !m.editing),
          ]
        : rawModels;

    final picked = await showLiquidGlassSheet<String>(
      context: context,
      detents: const <double>[0.62, 0.88],
      builder: (sheetContext) => _ImageModelPickerSheet(
        title: forEdit
            ? S.of(sheetContext).tr('选择修图模型', 'Choose edit model')
            : S.of(sheetContext).tr('选择生图模型', 'Choose generation model'),
        providerName: _providerDisplayName(providerId),
        models: ordered,
        currentModelId: current,
        status: state?.status ?? _ModelsLoadStatus.loaded,
        error: state?.error,
        onRefresh: () async {
          await _fetchModelsFor(providerId, force: true);
          return _modelsState[providerId] ?? const _ProviderModelsState(status: _ModelsLoadStatus.loaded);
        },
      ),
    );
    if (!mounted || picked == null) return;
    setState(() {
      if (picked == _kCustomModelSentinel) {
        if (forEdit) {
          _customEditModelMode = true;
        } else {
          _customGenModelMode = true;
        }
      } else {
        if (forEdit) {
          _editModelController.text = picked;
          _customEditModelMode = false;
        } else {
          _modelController.text = picked;
          _customGenModelMode = false;
        }
      }
      _error = null;
      _feedback = null;
    });
  }

  List<Widget> _buildModelRows({
    required BuildContext context,
    required bool forEdit,
    required String providerId,
    required TextEditingController controller,
    required bool customMode,
    required bool busy,
  }) {
    final s = S.of(context);
    final state = providerId.isEmpty ? null : _modelsState[providerId];
    final isLoading = state?.status == _ModelsLoadStatus.loading;
    final models = state?.models ?? const <ImageCandidateModel>[];
    final modelId = controller.text.trim();
    final prefix = forEdit ? 'image-gen-edit' : 'image-gen';

    String? statusSubtitle;
    if (isLoading) {
      statusSubtitle = s.tr('正在获取模型列表…', 'Loading models…');
    } else if (state?.status == _ModelsLoadStatus.error) {
      statusSubtitle = s.tr('获取失败：${state?.error ?? ''}', 'Failed to load: ${state?.error ?? ''}');
    } else if (state?.status == _ModelsLoadStatus.loaded && models.isEmpty) {
      statusSubtitle = s.tr('未获取到模型，可点击刷新或使用自定义模型 ID', 'No models returned; retry or enter a custom ID');
    }

    return <Widget>[
      if (!customMode)
        GroupedRow(
          key: ValueKey<String>('$prefix-model-row'),
          title: forEdit ? s.tr('修图模型', 'Edit model') : s.tr('生图模型', 'Generation model'),
          subtitle: statusSubtitle,
          value: modelId.isEmpty
              ? (isLoading ? s.tr('加载中…', 'Loading…') : s.tr('请选择模型', 'Choose a model'))
              : _modelDisplayLabel(providerId, modelId),
          showChevron: providerId.isNotEmpty,
          onTap: busy || providerId.isEmpty ? null : () => unawaited(_openModelPicker(forEdit: forEdit)),
        ),
      if (providerId.isNotEmpty)
        GroupedRow(
          key: ValueKey<String>('$prefix-refresh-models'),
          icon: BotSeatIcons.refresh,
          title: customMode ? s.tr('从服务商列表选择模型', 'Pick from provider list') : s.tr('刷新模型列表', 'Refresh model list'),
          value: isLoading
              ? s.tr('获取中…', 'Loading…')
              : (models.isNotEmpty ? s.tr('${models.length} 个模型', '${models.length} models') : null),
          onTap: busy || isLoading
              ? null
              : () {
                  if (customMode) {
                    setState(() {
                      if (forEdit) {
                        _customEditModelMode = false;
                      } else {
                        _customGenModelMode = false;
                      }
                    });
                    unawaited(_openModelPicker(forEdit: forEdit));
                  } else {
                    unawaited(_fetchModelsFor(providerId, force: true));
                  }
                },
        ),
    ];
  }

  @override
  Widget build(BuildContext context) {
    final controller = AppScope.of(context);
    final s = S.of(context);
    if (!controller.modelSettingsVisible) {
      return ShellPage(
        key: const ValueKey<String>('image-gen-blocked'),
        title: s.tr('图片生成', 'Image generation'),
        children: <Widget>[EnterpriseModelBlockedNotice(enterpriseName: controller.enterpriseName)],
      );
    }

    final hasGenModel = _providerId.isNotEmpty && _modelController.text.trim().isNotEmpty;
    final busy = _saving || _testingMode != null;

    return ShellPage(
      key: const ValueKey<String>('image-generation-screen'),
      title: s.tr('图片生成', 'Image generation'),
      children: <Widget>[
        if (_error != null) ShellNotice(tone: NoticeTone.danger, message: _error!),
        if (_feedback != null)
          ShellNotice(
            key: const ValueKey<String>('image-gen-feedback'),
            tone: _feedbackOk ? NoticeTone.success : NoticeTone.danger,
            message: _feedback!,
          ),
        if (_loading)
          ShellNotice(message: s.tr('正在加载图片生成配置…', 'Loading image generation settings…'))
        else ...<Widget>[
          GroupedSection(
            footer: s.tr('开启后，机器人可以在对话中生成和编辑图片。', 'Allow bots to generate and edit images in conversations.'),
            children: <Widget>[
              GroupedRow(
                title: s.tr('启用图片生成', 'Enable image generation'),
                value: _enabled ? s.tr('已开启', 'On') : s.tr('已关闭', 'Off'),
                trailing: CapsuleToggle(
                  key: const ValueKey<String>('image-gen-enabled-toggle'),
                  value: _enabled,
                  semanticLabel: s.tr('启用图片生成', 'Enable image generation'),
                  onChanged: busy ? null : _onToggleEnabled,
                ),
              ),
            ],
          ),
          if (_providers.isEmpty)
            ShellNotice(
              key: const ValueKey<String>('image-gen-no-providers'),
              tone: NoticeTone.warning,
              message: s.tr(
                '暂无支持图片生成的已连接服务商，请先在「AI 模型」中连接 OpenAI、OpenRouter 或兼容服务商。',
                'No connected providers support image generation yet. Connect OpenAI, OpenRouter, or a compatible provider in AI Models first.',
              ),
            ),
          GroupedSection(
            header: s.tr('生图模型', 'Generation model'),
            children: <Widget>[
              GroupedRow(
                key: const ValueKey<String>('image-gen-provider-row'),
                title: s.tr('服务商', 'Provider'),
                value: _providerId.isEmpty ? s.tr('未选择', 'Not selected') : _providerDisplayName(_providerId),
                showChevron: _providers.isNotEmpty,
                onTap: busy || _providers.isEmpty ? null : () => unawaited(_pickProvider(forEdit: false)),
              ),
              ..._buildModelRows(
                context: context,
                forEdit: false,
                providerId: _providerId,
                controller: _modelController,
                customMode: _customGenModelMode,
                busy: busy,
              ),
            ],
          ),
          if (_customGenModelMode)
            ShellTextField(
              controller: _modelController,
              fieldKey: const ValueKey<String>('image-gen-model-input'),
              label: s.tr('自定义生图模型 ID', 'Custom generation model ID'),
              placeholder: 'gpt-image-1',
              mono: true,
              onChanged: (_) => setState(() {
                _error = null;
                _feedback = null;
              }),
            ),
          GroupedSection(
            header: s.tr('修图模型', 'Edit model'),
            footer: s.tr('关闭时默认跟随生图模型。', 'Follows the generation model when disabled.'),
            children: <Widget>[
              GroupedRow(
                title: s.tr('使用独立修图模型', 'Separate edit model'),
                trailing: CapsuleToggle(
                  key: const ValueKey<String>('image-gen-separate-edit-toggle'),
                  value: _useSeparateEdit,
                  semanticLabel: s.tr('使用独立修图模型', 'Separate edit model'),
                  onChanged: busy
                      ? null
                      : (v) {
                          final nextEditProvider = _editProviderId.isNotEmpty
                              ? _editProviderId
                              : (_providerId.isNotEmpty
                                  ? _providerId
                                  : (_providers.isNotEmpty ? _providers.first.id : ''));
                          setState(() {
                            _useSeparateEdit = v;
                            if (v) _editProviderId = nextEditProvider;
                          });
                          if (v && nextEditProvider.isNotEmpty) {
                            unawaited(_fetchModelsFor(nextEditProvider));
                          }
                        },
                ),
              ),
              if (_useSeparateEdit) ...<Widget>[
                GroupedRow(
                  key: const ValueKey<String>('image-gen-edit-provider-row'),
                  title: s.tr('修图服务商', 'Edit provider'),
                  value: _editProviderId.isEmpty ? s.tr('未选择', 'Not selected') : _providerDisplayName(_editProviderId),
                  showChevron: _providers.isNotEmpty,
                  onTap: busy || _providers.isEmpty ? null : () => unawaited(_pickProvider(forEdit: true)),
                ),
                ..._buildModelRows(
                  context: context,
                  forEdit: true,
                  providerId: _editProviderId,
                  controller: _editModelController,
                  customMode: _customEditModelMode,
                  busy: busy,
                ),
              ],
            ],
          ),
          if (_useSeparateEdit && _customEditModelMode)
            ShellTextField(
              controller: _editModelController,
              fieldKey: const ValueKey<String>('image-gen-edit-model-input'),
              label: s.tr('自定义修图模型 ID', 'Custom edit model ID'),
              placeholder: 'gpt-image-1',
              mono: true,
              onChanged: (_) => setState(() {
                _error = null;
                _feedback = null;
              }),
            ),
          ShellTextField(
            controller: _maxCallsController,
            fieldKey: const ValueKey<String>('image-gen-max-calls-input'),
            label: s.tr('单轮最大生图次数（1–100，留空不限）', 'Max calls per turn (1–100, blank for no cap)'),
            placeholder: s.tr('留空表示不限次数', 'Leave blank for unlimited'),
            keyboardType: TextInputType.number,
            mono: true,
            onChanged: (_) => setState(() {
              _error = null;
              _feedback = null;
            }),
          ),
          const SizedBox(height: 12),
          Padding(
            padding: const EdgeInsets.symmetric(horizontal: BotSeatMetrics.cardInset),
            child: Column(
              crossAxisAlignment: CrossAxisAlignment.stretch,
              children: <Widget>[
                PrimaryActionPill(
                  key: const ValueKey<String>('image-gen-save-btn'),
                  label: _saving ? s.tr('保存中…', 'Saving…') : s.save,
                  expand: true,
                  onPressed: busy ? null : () => unawaited(_persist()),
                ),
                const SizedBox(height: 8),
                Row(
                  children: <Widget>[
                    Expanded(
                      child: PrimaryActionPill(
                        key: const ValueKey<String>('image-gen-test-gen-btn'),
                        label: _testingMode == 'generate' ? s.tr('测试中…', 'Testing…') : s.tr('测试生图', 'Test generation'),
                        secondary: true,
                        expand: true,
                        onPressed: busy || !hasGenModel ? null : () => unawaited(_runTest('generate')),
                      ),
                    ),
                    const SizedBox(width: 8),
                    Expanded(
                      child: PrimaryActionPill(
                        key: const ValueKey<String>('image-gen-test-edit-btn'),
                        label: _testingMode == 'edit' ? s.tr('测试中…', 'Testing…') : s.tr('测试修图', 'Test editing'),
                        secondary: true,
                        expand: true,
                        onPressed: busy || !hasGenModel ? null : () => unawaited(_runTest('edit')),
                      ),
                    ),
                  ],
                ),
                if (hasGenModel || _hasSavedModel) ...<Widget>[
                  const SizedBox(height: 8),
                  PrimaryActionPill(
                    key: const ValueKey<String>('image-gen-clear-btn'),
                    label: s.tr('清除模型配置', 'Clear model'),
                    secondary: true,
                    expand: true,
                    onPressed: busy ? null : () => unawaited(_persist(clear: true)),
                  ),
                ],
              ],
            ),
          ),
        ],
      ],
    );
  }
}

class _ImageModelPickerSheet extends StatefulWidget {
  const _ImageModelPickerSheet({
    required this.title,
    required this.providerName,
    required this.models,
    required this.currentModelId,
    required this.status,
    required this.error,
    required this.onRefresh,
  });

  final String title;
  final String providerName;
  final List<ImageCandidateModel> models;
  final String currentModelId;
  final _ModelsLoadStatus status;
  final String? error;
  final Future<_ProviderModelsState> Function() onRefresh;

  @override
  State<_ImageModelPickerSheet> createState() => _ImageModelPickerSheetState();
}

class _ImageModelPickerSheetState extends State<_ImageModelPickerSheet> {
  final TextEditingController _query = TextEditingController();
  late List<ImageCandidateModel> _models;
  late _ModelsLoadStatus _status;
  String? _error;

  @override
  void initState() {
    super.initState();
    _models = widget.models;
    _status = widget.status;
    _error = widget.error;
  }

  @override
  void dispose() {
    _query.dispose();
    super.dispose();
  }

  Future<void> _refresh() async {
    setState(() {
      _status = _ModelsLoadStatus.loading;
      _error = null;
    });
    final next = await widget.onRefresh();
    if (!mounted) return;
    setState(() {
      _models = next.models;
      _status = next.status;
      _error = next.error;
    });
  }

  @override
  Widget build(BuildContext context) {
    final s = S.of(context);
    final p = BotSeatTheme.of(context).palette;
    final q = _query.text.trim().toLowerCase();
    final filtered = q.isEmpty
        ? _models
        : _models
            .where((m) => m.id.toLowerCase().contains(q) || m.name.toLowerCase().contains(q))
            .toList(growable: false);
    final likely = filtered.where((m) => m.likelyImage).toList(growable: false);
    final other = filtered.where((m) => !m.likelyImage).toList(growable: false);
    final showSections = likely.isNotEmpty && other.isNotEmpty;

    Widget rowFor(ImageCandidateModel m) => GroupedRow(
          key: ValueKey<String>('image-gen-model-option-${m.id}'),
          title: m.name,
          subtitle: m.name != m.id ? m.id : null,
          trailing: m.id == widget.currentModelId ? Icon(BotSeatIcons.check, size: 18, color: p.link) : null,
          onTap: () => Navigator.of(context).pop(m.id),
        );

    return ShellSheetBody(
      title: widget.title,
      subtitle: widget.providerName,
      children: <Widget>[
        Padding(
          padding: const EdgeInsets.symmetric(horizontal: BotSeatMetrics.cardInset, vertical: 4),
          child: Row(
            children: <Widget>[
              Expanded(
                child: SearchPillField(
                  key: const ValueKey<String>('image-gen-model-search'),
                  controller: _query,
                  placeholder: s.tr('搜索模型', 'Search models'),
                  onChanged: (_) => setState(() {}),
                ),
              ),
              const SizedBox(width: 8),
              InlineCapsuleButton(
                key: const ValueKey<String>('image-gen-sheet-refresh'),
                label: _status == _ModelsLoadStatus.loading ? s.tr('刷新中…', 'Loading…') : s.tr('刷新', 'Refresh'),
                onPressed: _status == _ModelsLoadStatus.loading ? null : () => unawaited(_refresh()),
              ),
            ],
          ),
        ),
        if (_status == _ModelsLoadStatus.loading)
          ShellNotice(message: s.tr('正在获取模型列表…', 'Loading models…'))
        else if (_status == _ModelsLoadStatus.error)
          ShellNotice(
            tone: NoticeTone.danger,
            message: s.tr('获取模型列表失败：${_error ?? ''}', 'Failed to load models: ${_error ?? ''}'),
          )
        else if (filtered.isEmpty)
          ShellNotice(
            message: _models.isEmpty
                ? s.tr('未从该服务商获取到模型，可点击刷新或使用自定义模型 ID。',
                    'No models returned by this provider. Retry or enter a custom model ID.')
                : s.tr('没有匹配的模型。', 'No matching models.'),
          )
        else if (showSections) ...<Widget>[
          GroupedSection(
            header: s.tr('推荐生图模型', 'Likely image models'),
            children: <Widget>[for (final m in likely) rowFor(m)],
          ),
          GroupedSection(
            header: s.tr('该服务商的全部模型', 'All provider models'),
            children: <Widget>[for (final m in other) rowFor(m)],
          ),
        ] else
          GroupedSection(
            children: <Widget>[for (final m in filtered) rowFor(m)],
          ),
        GroupedSection(
          children: <Widget>[
            GroupedRow(
              key: const ValueKey<String>('image-gen-custom-model-option'),
              icon: BotSeatIcons.pencil,
              title: s.tr('自定义模型 ID…', 'Custom model ID…'),
              subtitle: s.tr('手动填写未列出的模型标识', 'Manually enter a model ID not listed above'),
              showChevron: true,
              onTap: () => Navigator.of(context).pop(_kCustomModelSentinel),
            ),
          ],
        ),
      ],
    );
  }
}
