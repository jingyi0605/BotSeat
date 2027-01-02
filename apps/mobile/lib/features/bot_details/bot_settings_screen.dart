import 'dart:async';
import 'dart:convert';

import 'package:botseat_mobile/design_system/design_system.dart';
import 'package:botseat_mobile/l10n/app_strings.dart';
import 'package:botseat_mobile/live/bot_activity.dart';
import 'package:botseat_mobile/live/live_backend_service.dart';
import 'package:botseat_mobile/router/app_routes.dart';
import 'package:botseat_mobile/state/app_state.dart';
import 'package:flutter/services.dart';
import 'package:flutter/widgets.dart';
import 'package:image_picker/image_picker.dart';
import 'package:share_plus/share_plus.dart';

import '../outcomes/widgets/workspace_kit.dart';
import '../settings/shell_kit.dart';

enum _SaveStatus { saved, saving, error }

/// A photo chosen for the bot avatar.
typedef BotPhotoPick = ({Uint8List bytes, String mimeType});

/// Picks an avatar photo from the gallery or camera; returns null when cancelled.
typedef BotPhotoPicker = Future<BotPhotoPick?> Function({required bool camera});

/// Shares the exported bot template file; returns false when sharing is unavailable.
typedef BotTemplateSharer = Future<bool> Function(String fileName, String json);

/// Test seams: widget tests replace the platform picker / share sheet.
@visibleForTesting
BotPhotoPicker? botPhotoPickerOverride;
@visibleForTesting
BotTemplateSharer? botTemplateSharerOverride;

Future<BotPhotoPick?> _pickBotPhoto({required bool camera}) async {
  final picked = await ImagePicker().pickImage(
    source: camera ? ImageSource.camera : ImageSource.gallery,
    maxWidth: 1024,
    maxHeight: 1024,
    imageQuality: 88,
  );
  if (picked == null) return null;
  final bytes = await picked.readAsBytes();
  final lower = picked.name.toLowerCase();
  final mime = lower.endsWith('.png') ? 'image/png' : (lower.endsWith('.webp') ? 'image/webp' : 'image/jpeg');
  return (bytes: bytes, mimeType: mime);
}

Future<bool> _shareTemplateFile(String fileName, String json) async {
  final bytes = Uint8List.fromList(utf8.encode(json));
  final result = await SharePlus.instance.share(
    ShareParams(
      files: <XFile>[XFile.fromData(bytes, mimeType: 'application/json', name: fileName)],
      fileNameOverrides: <String>[fileName],
      subject: fileName,
    ),
  );
  return result.status != ShareResultStatus.unavailable;
}

/// `/bot/:id/settings` — Bot Settings (`07-bot-settings.html`), mirroring desktop
/// `BotSettingsPanel.tsx` and `BotComputerSetting.tsx`:
/// - Auto-saves on blur / toggle / selection (no Cancel / Save buttons)
/// - Top title capsule displays "更改自动保存" and trailing Info button opens Bot Info
/// - Section order: Avatar → Profile → Model → Cloud Computer → Image Generation → Automation → Management
/// - Enterprise space: hides entire Model group and Voice row (`AGENTS.md`)
/// - Identity recognition supports change history and concurrent update conflict resolution
class BotSettingsScreen extends StatefulWidget {
  const BotSettingsScreen({super.key, required this.botId});

  final String botId;

  @override
  State<BotSettingsScreen> createState() => _BotSettingsScreenState();
}

class _BotSettingsScreenState extends State<BotSettingsScreen> {
  static const List<BotAvatarShape> _shapeOrder = <BotAvatarShape>[
    BotAvatarShape.bulb,
    BotAvatarShape.round,
    BotAvatarShape.visor,
    BotAvatarShape.square,
    BotAvatarShape.capsule,
  ];

  static const List<BotAvatarColor> _colorOrder = <BotAvatarColor>[
    BotAvatarColor.coral,
    BotAvatarColor.cyan,
    BotAvatarColor.purple,
    BotAvatarColor.blue,
    BotAvatarColor.pink,
    BotAvatarColor.green,
    BotAvatarColor.amber,
    BotAvatarColor.slate,
  ];

  static const List<String> _reasoningLevels = <String>['minimal', 'low', 'medium', 'high', 'xhigh'];

  late final TextEditingController _nameCtrl = TextEditingController();
  late final TextEditingController _titleCtrl = TextEditingController();
  late final TextEditingController _descCtrl = TextEditingController();
  late final TextEditingController _identityCtrl = TextEditingController();

  final FocusNode _nameFocus = FocusNode();
  final FocusNode _titleFocus = FocusNode();
  final FocusNode _descFocus = FocusNode();
  final FocusNode _identityFocus = FocusNode();

  bool _initialized = false;
  Timer? _profileDebounce;
  _SaveStatus _saveStatus = _SaveStatus.saved;
  String? _statusNotice;
  bool _statusNoticeError = false;

  // Identity conflict tracking (mirrors `BotSettingsPanel.tsx`).
  String _identityBase = '';
  String? _identityDraft;
  bool _savingIdentity = false;

  List<BotModelCatalogEntry> _modelCatalog = const <BotModelCatalogEntry>[];

  @override
  void initState() {
    super.initState();
    _nameFocus.addListener(_onNameFocusChanged);
    _titleFocus.addListener(_onProfileFocusChanged);
    _descFocus.addListener(_onProfileFocusChanged);
    _identityFocus.addListener(_onIdentityFocusChanged);
  }

  @override
  void didChangeDependencies() {
    super.didChangeDependencies();
    if (_initialized) return;
    _initialized = true;
    _hydrateFromController();
    WidgetsBinding.instance.addPostFrameCallback((_) {
      if (mounted) _loadLiveData();
    });
  }

  @override
  void didUpdateWidget(BotSettingsScreen oldWidget) {
    super.didUpdateWidget(oldWidget);
    if (oldWidget.botId != widget.botId) {
      _profileDebounce?.cancel();
      _identityDraft = null;
      _hydrateFromController();
      _loadLiveData();
    }
  }

  void _hydrateFromController() {
    final controller = AppScope.read(context);
    final locale = S.of(context).locale;
    final bot = controller.botById(widget.botId) ?? controller.bots.firstOrNull;
    if (bot == null) return;
    _nameCtrl.text = bot.name.resolve(locale);
    _titleCtrl.text = bot.roleTag?.resolve(locale) ?? '';
    _descCtrl.text = bot.description.resolve(locale);
    _identityBase = bot.instructions;
    _identityCtrl.text = bot.instructions;
  }

  Future<void> _loadLiveData() async {
    final controller = AppScope.read(context);
    final live = LiveBackendService.maybeOf(controller);
    if (!controller.isLive || live == null) return;
    try {
      final detail = await live.fetchBotDetail(widget.botId);
      if (mounted && detail != null) {
        if (!_nameFocus.hasFocus) _nameCtrl.text = detail.name.resolve(S.of(context).locale);
        if (!_titleFocus.hasFocus) _titleCtrl.text = detail.roleTag?.resolve(S.of(context).locale) ?? '';
        if (!_descFocus.hasFocus) _descCtrl.text = detail.description.resolve(S.of(context).locale);
        if (_identityDraft == null && !_identityFocus.hasFocus) {
          _identityBase = detail.instructions;
          _identityCtrl.text = detail.instructions;
        }
      }
      await live.listExecutionEnvironments();
      if (!controller.isEnterprise) {
        final catalog = await live.fetchInferenceCatalog(providerId: detail?.modelProviderId);
        if (mounted) setState(() => _modelCatalog = catalog);
      }
    } catch (_) {}
  }

  @override
  void dispose() {
    _profileDebounce?.cancel();
    _nameFocus.removeListener(_onNameFocusChanged);
    _titleFocus.removeListener(_onProfileFocusChanged);
    _descFocus.removeListener(_onProfileFocusChanged);
    _identityFocus.removeListener(_onIdentityFocusChanged);
    _nameFocus.dispose();
    _titleFocus.dispose();
    _descFocus.dispose();
    _identityFocus.dispose();
    _nameCtrl.dispose();
    _titleCtrl.dispose();
    _descCtrl.dispose();
    _identityCtrl.dispose();
    super.dispose();
  }

  void _onNameFocusChanged() {
    if (_nameFocus.hasFocus) return;
    final controller = AppScope.read(context);
    final bot = controller.botById(widget.botId);
    if (bot != null && _nameCtrl.text.trim().isEmpty) {
      _nameCtrl.text = bot.name.resolve(S.of(context).locale);
    }
    _flushProfileSave();
  }

  void _onProfileFocusChanged() {
    if (!_titleFocus.hasFocus && !_descFocus.hasFocus) {
      _flushProfileSave();
    }
  }

  void _onIdentityFocusChanged() {
    if (_identityFocus.hasFocus) return;
    final controller = AppScope.read(context);
    final bot = controller.botById(widget.botId);
    if (bot == null) return;
    final current = bot.instructions;
    final conflict = _hasIdentityConflict(current);
    if (_identityDraft != null && _identityDraft != current && !conflict) {
      unawaited(_saveIdentity(overwrite: false));
    }
  }

  bool _hasIdentityConflict(String currentInstructions) {
    return _identityDraft != null && _identityDraft != currentInstructions && _identityBase != currentInstructions;
  }

  void _queueProfileSave() {
    _profileDebounce?.cancel();
    _profileDebounce = Timer(const Duration(milliseconds: 400), () {
      if (mounted) unawaited(_persistProfileFields());
    });
  }

  void _flushProfileSave() {
    _profileDebounce?.cancel();
    _profileDebounce = null;
    if (mounted) unawaited(_persistProfileFields());
  }

  void _showTransientNotice(String msg, {bool error = false}) {
    setState(() {
      _statusNotice = msg;
      _statusNoticeError = error;
    });
    Future<void>.delayed(const Duration(seconds: 3), () {
      if (mounted && _statusNotice == msg) {
        setState(() => _statusNotice = null);
      }
    });
  }

  Future<void> _applyPatch({
    required BotProfile Function(BotProfile current) optimistic,
    required Map<String, Object?> serverPatch,
  }) async {
    final controller = AppScope.read(context);
    final current = controller.botById(widget.botId);
    if (current == null) return;
    controller.updateBot(optimistic(current));

    final live = LiveBackendService.maybeOf(controller);
    if (!controller.isLive || live == null) {
      if (mounted) setState(() => _saveStatus = _SaveStatus.saved);
      return;
    }

    if (mounted) setState(() => _saveStatus = _SaveStatus.saving);
    try {
      await live.patchBot(current.id, serverPatch);
      if (mounted) setState(() => _saveStatus = _SaveStatus.saved);
    } catch (_) {
      if (mounted) setState(() => _saveStatus = _SaveStatus.error);
    }
  }

  Future<void> _persistProfileFields() async {
    final controller = AppScope.read(context);
    final bot = controller.botById(widget.botId);
    if (bot == null) return;
    final locale = S.of(context).locale;
    final nextName = _nameCtrl.text.trim();
    final nextTitle = _titleCtrl.text.trim();
    final nextDesc = _descCtrl.text.trim();
    final curName = bot.name.resolve(locale);
    final curTitle = bot.roleTag?.resolve(locale) ?? '';
    final curDesc = bot.description.resolve(locale);

    final effectiveName = nextName.isEmpty ? curName : nextName;
    if (effectiveName == curName && nextTitle == curTitle && nextDesc == curDesc) return;

    await _applyPatch(
      optimistic: (b) => b.copyWith(
        name: effectiveName == curName ? b.name : LocalizedText.same(effectiveName),
        roleTag: nextTitle.isEmpty ? null : LocalizedText.same(nextTitle),
        clearRoleTag: nextTitle.isEmpty,
        description: LocalizedText.same(nextDesc),
      ),
      serverPatch: <String, Object?>{
        if (nextName.isNotEmpty) 'name': nextName,
        'title': nextTitle,
        'description': nextDesc,
      },
    );
  }

  Future<void> _saveIdentity({required bool overwrite}) async {
    final controller = AppScope.read(context);
    final bot = controller.botById(widget.botId);
    if (bot == null || _identityDraft == null || _savingIdentity) return;
    final draft = _identityDraft!;
    if (draft == bot.instructions) {
      setState(() {
        _identityDraft = null;
        _identityBase = bot.instructions;
      });
      return;
    }
    if (!overwrite && _hasIdentityConflict(bot.instructions)) return;

    setState(() {
      _savingIdentity = true;
      _saveStatus = _SaveStatus.saving;
    });
    try {
      await _applyPatch(
        optimistic: (b) => b.copyWith(instructions: draft),
        serverPatch: <String, Object?>{'identityRecognition': draft},
      );
      if (mounted) {
        setState(() {
          _identityDraft = null;
          _identityBase = draft;
          _saveStatus = _SaveStatus.saved;
        });
      }
    } catch (_) {
      if (mounted) setState(() => _saveStatus = _SaveStatus.error);
    } finally {
      if (mounted) setState(() => _savingIdentity = false);
    }
  }

  Future<void> _updateAvatar(BotAvatarSpec next) async {
    final serverColor = switch (next.color) {
      BotAvatarColor.coral => 'coral',
      BotAvatarColor.cyan => 'teal',
      BotAvatarColor.purple => 'indigo',
      BotAvatarColor.blue => 'sky',
      BotAvatarColor.pink => 'rose',
      BotAvatarColor.green => 'mint',
      BotAvatarColor.amber => 'amber',
      BotAvatarColor.slate => 'slate',
    };
    await _applyPatch(
      optimistic: (b) => b.copyWith(
        avatar: BotAvatarSpec(
          next.color,
          next.shape,
          robotColor: serverColor,
          avatarUrl: b.avatarUrl,
        ),
      ),
      serverPatch: <String, Object?>{
        'icon': next.wire,
        'color': serverColor,
      },
    );
  }

  Future<void> _uploadAvatarPhoto(BotProfile bot, {required bool camera}) async {
    final s = S.of(context);
    final controller = AppScope.read(context);
    final live = LiveBackendService.maybeOf(controller);
    try {
      final picked = await (botPhotoPickerOverride ?? _pickBotPhoto)(camera: camera);
      if (picked == null || !mounted) return;
      setState(() => _saveStatus = _SaveStatus.saving);
      if (controller.isLive && live != null) {
        await live.uploadBotAvatar(bot.id, picked.bytes, picked.mimeType);
      } else {
        controller.updateBot(bot.copyWith(avatarUrl: 'local://bot-avatar/${bot.id}'));
      }
      if (mounted) setState(() => _saveStatus = _SaveStatus.saved);
    } catch (err) {
      if (!mounted) return;
      setState(() => _saveStatus = _SaveStatus.error);
      _showTransientNotice(
        '${s.tr('头像上传失败：', 'Avatar upload failed: ')}${FfiSignInDelegate.formatMobileError(err)}',
        error: true,
      );
    }
  }

  Future<void> _openAvatarPhotoSheet(BotProfile bot) async {
    final s = S.of(context);
    final controller = AppScope.read(context);
    final live = LiveBackendService.maybeOf(controller);
    final hasPhoto = bot.avatarUrl != null && bot.avatarUrl!.isNotEmpty;

    final action = await showOptionSheet<String>(
      context,
      title: s.tr('机器人头像', 'Bot Avatar'),
      message: s.tr('上传照片，或在下方选择造型与配色。', 'Upload a photo, or pick a shape and color below.'),
      options: <SheetOption<String>>[
        SheetOption<String>(
          value: 'gallery',
          label: s.tr('从相册选择', 'Choose from gallery'),
          icon: BotSeatIcons.photo,
        ),
        SheetOption<String>(
          value: 'camera',
          label: s.tr('拍照', 'Take a photo'),
          icon: BotSeatIcons.camera,
        ),
        if (hasPhoto)
          SheetOption<String>(
            value: 'remove',
            label: s.tr('恢复机器人造型', 'Remove photo & use robot look'),
            icon: BotSeatIcons.trash,
            destructive: true,
          ),
      ],
    );
    if ((action == 'gallery' || action == 'camera') && mounted) {
      await _uploadAvatarPhoto(bot, camera: action == 'camera');
      return;
    }
    if (action == 'remove' && mounted) {
      if (controller.isLive && live != null) {
        try {
          setState(() => _saveStatus = _SaveStatus.saving);
          await live.deleteBotAvatar(bot.id);
          if (mounted) setState(() => _saveStatus = _SaveStatus.saved);
        } catch (_) {
          if (mounted) setState(() => _saveStatus = _SaveStatus.error);
        }
      } else {
        controller
            .updateBot(bot.copyWith(clearAvatarUrl: true, avatar: BotAvatarSpec(bot.avatar.color, bot.avatar.shape)));
      }
    }
  }

  Future<void> _openIdentityHistorySheet(BotProfile bot) async {
    final s = S.of(context);
    final controller = AppScope.read(context);
    final live = LiveBackendService.maybeOf(controller);
    List<BotIdentityRevisionItem> revisions;
    if (controller.isLive && live != null) {
      try {
        revisions = await live.listBotIdentityRevisions(bot.id);
      } catch (_) {
        revisions = const <BotIdentityRevisionItem>[];
      }
    } else {
      final now = DateTime.now();
      revisions = <BotIdentityRevisionItem>[
        BotIdentityRevisionItem(
          id: 'rev-current',
          botId: bot.id,
          source: 'owner',
          content: bot.instructions,
          charCount: bot.instructions.length,
          createdAt: now.subtract(const Duration(hours: 2)),
        ),
        BotIdentityRevisionItem(
          id: 'rev-prev',
          botId: bot.id,
          source: 'baseline',
          content: s.tr(
            '你是团队的研究员。聚焦竞品对比与来源核验，优先用简洁表格给出结论。',
            'You are the team researcher. Focus on competitor benchmarks and verified sources.',
          ),
          charCount: 34,
          createdAt: now.subtract(const Duration(days: 2)),
        ),
      ];
    }
    if (!mounted) return;

    await showLiquidGlassSheet<void>(
      context: context,
      detents: const <double>[0.58, 0.85],
      builder: (sheetCtx) {
        final theme = BotSeatTheme.of(sheetCtx);
        return ShellSheetBody(
          title: s.tr('身份认知变更历史', 'Identity Change History'),
          children: <Widget>[
            if (revisions.isEmpty)
              Padding(
                padding: const EdgeInsets.all(24),
                child: Text(
                  s.tr('暂无变更记录', 'No revision history yet'),
                  textAlign: TextAlign.center,
                  style: theme.typography.secondary,
                ),
              )
            else
              GroupedSection(
                children: <Widget>[
                  for (final rev in revisions)
                    Padding(
                      key: ValueKey<String>('identity-rev-${rev.id}'),
                      padding: const EdgeInsets.fromLTRB(14, 10, 14, 10),
                      child: Column(
                        crossAxisAlignment: CrossAxisAlignment.start,
                        children: <Widget>[
                          Row(
                            children: <Widget>[
                              StatusPill(
                                label: rev.source == 'bot'
                                    ? s.tr('机器人更新', 'Bot')
                                    : (rev.source == 'baseline' ? s.tr('初始版本', 'Baseline') : s.tr('所有者编辑', 'Owner')),
                                tone: rev.source == 'bot' ? StatusTone.pendingApproval : StatusTone.neutral,
                              ),
                              const SizedBox(width: 8),
                              Text(
                                '${formatActivityClockTime(rev.createdAt, s.locale)} · ${rev.charCount} 字',
                                style: theme.typography.caption,
                              ),
                              const Spacer(),
                              InlineCapsuleButton(
                                label: s.tr('恢复', 'Restore'),
                                onPressed: () async {
                                  Navigator.of(sheetCtx).pop();
                                  if (controller.isLive && live != null) {
                                    setState(() => _saveStatus = _SaveStatus.saving);
                                    try {
                                      final restored = await live.restoreBotIdentityRevision(bot.id, rev.id);
                                      final nextText = restored?.instructions ?? rev.content;
                                      if (mounted) {
                                        _identityBase = nextText;
                                        _identityDraft = null;
                                        _identityCtrl.text = nextText;
                                        setState(() => _saveStatus = _SaveStatus.saved);
                                      }
                                    } catch (_) {
                                      if (mounted) setState(() => _saveStatus = _SaveStatus.error);
                                    }
                                  } else {
                                    controller.updateBot(bot.copyWith(instructions: rev.content));
                                    _identityBase = rev.content;
                                    _identityDraft = null;
                                    _identityCtrl.text = rev.content;
                                    setState(() => _saveStatus = _SaveStatus.saved);
                                  }
                                },
                              ),
                            ],
                          ),
                          const SizedBox(height: 6),
                          Text(
                            rev.content.isEmpty ? s.tr('（空）', '(empty)') : rev.content,
                            maxLines: 3,
                            overflow: TextOverflow.ellipsis,
                            style: theme.typography.secondary.copyWith(color: theme.palette.text2),
                          ),
                        ],
                      ),
                    ),
                ],
              ),
          ],
        );
      },
    );
  }

  Future<void> _openVoiceSheet(BotProfile bot) async {
    final s = S.of(context);
    final options = <(String, String)>[
      ('', s.tr('跟随服务端默认', 'Follow server default')),
      ('alloy', 'Alloy'),
      ('nova', 'Nova'),
      ('shimmer', 'Shimmer'),
      ('echo', 'Echo'),
    ];
    final current = bot.voice?.trim() ?? '';
    final picked = await showOptionSheet<String>(
      context,
      title: s.tr('对话音色', 'Conversation Voice'),
      message: s.tr('覆盖实时语音回复的默认音色，下次通话生效', 'Overrides the default realtime voice on next call'),
      options: <SheetOption<String>>[
        for (final opt in options) SheetOption<String>(value: opt.$1, label: opt.$2, selected: current == opt.$1),
      ],
    );
    if (picked == null || !mounted) return;
    await _applyPatch(
      optimistic: (b) => b.copyWith(voice: picked.isEmpty ? null : picked, clearVoice: picked.isEmpty),
      serverPatch: <String, Object?>{'voice': picked.isEmpty ? null : picked},
    );
  }

  Future<void> _openModelPickerSheet(BotProfile bot) async {
    final s = S.of(context);
    final controller = AppScope.read(context);
    final catalog = _modelCatalog.isNotEmpty
        ? _modelCatalog
        : <BotModelCatalogEntry>[
            const BotModelCatalogEntry(
              providerId: 'anthropic',
              providerName: 'Anthropic',
              modelId: 'claude-opus-5.5',
              modelName: 'Claude Opus 5.5',
            ),
            const BotModelCatalogEntry(
              providerId: 'anthropic',
              providerName: 'Anthropic',
              modelId: 'claude-sonnet-5.5',
              modelName: 'Claude Sonnet 5.5',
            ),
            const BotModelCatalogEntry(
              providerId: 'openai',
              providerName: 'OpenAI',
              modelId: 'gpt-5',
              modelName: 'GPT-5',
            ),
            const BotModelCatalogEntry(
              providerId: 'deepseek',
              providerName: 'DeepSeek',
              modelId: 'deepseek-r1',
              modelName: 'DeepSeek R1',
            ),
          ];

    final picked = await showOptionSheet<String>(
      context,
      title: s.tr('选择专属模型', 'Choose Dedicated Model'),
      options: <SheetOption<String>>[
        SheetOption<String>(
          value: '__global__',
          label: s.tr(
              '使用全局模型（${controller.settings.defaultModel}）', 'Use global model (${controller.settings.defaultModel})'),
          selected: !bot.hasDedicatedModel,
        ),
        for (final item in catalog)
          SheetOption<String>(
            value: '${item.providerId}::${item.modelId}::${item.modelName}',
            label: '${item.modelName} · ${item.providerName}',
            selected: bot.modelId == item.modelId || bot.model == item.modelName,
          ),
      ],
    );
    if (picked == null || !mounted) return;
    if (picked == '__global__') {
      await _applyPatch(
        optimistic: (b) => b.copyWith(
          clearDedicatedModel: true,
          model: '',
          effectiveModelLabel: controller.settings.defaultModel,
        ),
        serverPatch: <String, Object?>{'model': null},
      );
      return;
    }
    final parts = picked.split('::');
    final providerId = parts[0];
    final modelId = parts[1];
    final modelName = parts.length > 2 ? parts[2] : modelId;
    final reasoning = bot.modelReasoning ?? 'high';
    await _applyPatch(
      optimistic: (b) => b.copyWith(
        modelProviderId: providerId,
        modelId: modelId,
        model: modelName,
        modelReasoning: reasoning,
        effectiveModelLabel: modelName,
      ),
      serverPatch: <String, Object?>{
        'model': <String, Object?>{
          'providerId': providerId,
          'modelId': modelId,
          'reasoning': reasoning,
        },
      },
    );
  }

  Future<void> _openComputerPickerSheet(BotProfile bot, List<CloudComputerInfo> computers) async {
    final s = S.of(context);
    final defaultComp = computers.where((c) => c.isDefault).firstOrNull ?? computers.firstOrNull;
    final defaultLabel = defaultComp != null
        ? s.tr('跟随默认云电脑（${defaultComp.name}）', 'Follow default (${defaultComp.name})')
        : s.tr('跟随默认云电脑', 'Follow default computer');

    final picked = await showOptionSheet<String>(
      context,
      title: s.tr('绑定的云电脑', 'Assigned Cloud Computer'),
      options: <SheetOption<String>>[
        SheetOption<String>(
          value: '',
          label: defaultLabel,
          selected: bot.targetComputerId == null || bot.targetComputerId!.isEmpty,
        ),
        for (final comp in computers)
          SheetOption<String>(
            value: comp.id,
            label: '${comp.name}（${comp.isOnline ? s.tr('在线', 'Online') : s.tr('离线', 'Offline')}）',
            selected: bot.targetComputerId == comp.id,
          ),
      ],
    );
    if (picked == null || !mounted) return;
    final nextId = picked.isEmpty ? null : picked;
    await _applyPatch(
      optimistic: (b) => b.copyWith(targetComputerId: nextId, clearTargetComputerId: nextId == null),
      serverPatch: <String, Object?>{'targetComputerId': nextId},
    );
  }

  Future<void> _shareAsTemplate(BotProfile bot, List<RoutineItem> routines) async {
    final s = S.of(context);
    final payload = <String, Object?>{
      'schemaVersion': 1,
      'name': bot.name.resolve(s.locale),
      'title': bot.roleTag?.resolve(s.locale),
      'description': bot.description.resolve(s.locale),
      'identityRecognition': bot.instructions,
      'icon': bot.avatar.wire,
      'routines': <Map<String, Object?>>[
        for (final r in routines)
          <String, Object?>{
            'name': r.title.resolve(s.locale),
            'schedule': r.schedule.resolve(s.locale),
            'enabled': r.enabled,
          },
      ],
    };
    final json = const JsonEncoder.withIndent('  ').convert(payload);
    final safeName = payload['name'].toString().replaceAll(RegExp(r'[\\/:*?"<>|\s]+'), '_');
    final fileName = 'botseat-template-${safeName.isEmpty ? 'bot' : safeName}.json';
    var shared = false;
    try {
      shared = await (botTemplateSharerOverride ?? _shareTemplateFile)(fileName, json);
    } catch (_) {
      shared = false;
    }
    playHaptic(HapticEffect.lightTap);
    if (!shared) {
      await Clipboard.setData(ClipboardData(text: json));
    }
    if (mounted) {
      _showTransientNotice(
        shared
            ? s.tr('模板文件已导出（不含记忆）', 'Template file exported (memories excluded)')
            : s.tr('当前设备无法分享文件，模板 JSON 已复制到剪贴板（不含记忆）',
                'Sharing unavailable; template JSON copied to clipboard (memories excluded)'),
      );
    }
  }

  Future<void> _confirmDeleteBot(BotProfile bot) async {
    if (bot.isPrimary) return;
    final s = S.of(context);
    final name = bot.name.resolve(s.locale);
    final ok = await showShellConfirmSheet(
      context,
      title: s.tr('删除机器人「$name」？', 'Delete "$name"?'),
      message: s.tr('删除后该机器人的配置与定时任务将被移除，此操作不可撤销。', 'This permanently removes the bot and its scheduled tasks.'),
      confirmLabel: s.tr('删除机器人', 'Delete bot'),
      destructive: true,
    );
    if (!ok || !mounted) return;
    final controller = AppScope.read(context);
    final live = LiveBackendService.maybeOf(controller);
    try {
      if (controller.isLive && live != null) {
        await live.deleteBot(bot.id);
      } else {
        controller.removeBot(bot.id);
      }
      if (mounted) {
        Navigator.of(context).popUntil((route) => route.isFirst || route.settings.name == AppRoutes.directory);
      }
    } catch (err) {
      if (mounted) {
        _showTransientNotice(FfiSignInDelegate.formatMobileError(err), error: true);
      }
    }
  }

  String _reasoningLabel(String level, S s) => switch (level) {
        'minimal' => s.tr('极低', 'Min'),
        'low' => s.tr('低', 'Low'),
        'medium' => s.tr('中', 'Med'),
        'high' => s.tr('高', 'High'),
        'xhigh' => s.tr('最高', 'Max'),
        _ => s.tr('高', 'High'),
      };

  @override
  Widget build(BuildContext context) {
    final controller = AppScope.of(context);
    final s = S.of(context);
    final theme = BotSeatTheme.of(context);
    final p = theme.palette;
    final bot = controller.botById(widget.botId) ?? controller.bots.firstOrNull;
    final isEnterprise = controller.isEnterprise;

    if (bot == null) {
      return ShellPage(
        title: s.tr('机器人设置', 'Bot Settings'),
        children: <Widget>[
          Padding(
            padding: const EdgeInsets.fromLTRB(24, 80, 24, 0),
            child: Text(
              s.tr('未找到机器人', 'Bot not found'),
              textAlign: TextAlign.center,
              style: theme.typography.secondary,
            ),
          ),
        ],
      );
    }

    // Keep identity controller synced when bot updates externally and user is not editing.
    if (_identityDraft == null && !_identityFocus.hasFocus && _identityCtrl.text != bot.instructions) {
      _identityBase = bot.instructions;
      _identityCtrl.text = bot.instructions;
    }

    final identityConflict = _hasIdentityConflict(bot.instructions);
    final routines = controller.routinesFor(bot.id);
    final computers = controller.computers;
    final defaultComputer = computers.where((c) => c.isDefault).firstOrNull ?? computers.firstOrNull;
    final boundComputer = (bot.targetComputerId != null && bot.targetComputerId!.isNotEmpty)
        ? computers.where((c) => c.id == bot.targetComputerId).firstOrNull
        : null;
    final effectiveComputer = boundComputer ?? defaultComputer;
    final boundOffline = boundComputer != null && !boundComputer.isOnline;

    final followGlobal = !bot.hasDedicatedModel;
    final reasoning = _reasoningLevels.contains(bot.modelReasoning) ? bot.modelReasoning! : 'high';
    final activeModelName = followGlobal
        ? controller.settings.defaultModel
        : (bot.model.isNotEmpty ? bot.model : (bot.modelId ?? controller.settings.defaultModel));
    final effectiveModelDisplay = bot.effectiveModelLabel != null && bot.effectiveModelLabel!.isNotEmpty
        ? (bot.effectiveModelLabel!.contains('·')
            ? bot.effectiveModelLabel!
            : '${bot.effectiveModelLabel!} · ${_reasoningLabel(reasoning, s)}')
        : '$activeModelName · ${_reasoningLabel(reasoning, s)}';

    final autoSaveSubtitle = switch (_saveStatus) {
      _SaveStatus.saved => Row(
          mainAxisSize: MainAxisSize.min,
          children: <Widget>[
            Icon(BotSeatIcons.check, size: 12, color: p.ok),
            const SizedBox(width: 3),
            Text(s.tr('更改自动保存', 'Changes saved automatically')),
          ],
        ),
      _SaveStatus.saving => Text(s.tr('正在保存…', 'Saving…')),
      _SaveStatus.error => Text(
          s.tr('保存失败', 'Save failed'),
          style: TextStyle(color: p.danger),
        ),
    };

    final embedded = EmbeddedPaneHost.maybeOf(context)?.embedded ?? false;
    return ShellPage(
      extraTopPadding: 10,
      title: embedded ? s.tr('机器人设置', 'Bot Settings') : null,
      titleWidget: embedded
          ? Column(
              mainAxisAlignment: MainAxisAlignment.center,
              crossAxisAlignment: CrossAxisAlignment.start,
              children: <Widget>[
                Text(
                  s.tr('机器人设置', 'Bot Settings'),
                  maxLines: 1,
                  overflow: TextOverflow.ellipsis,
                  style: theme.typography.rowTitle.copyWith(fontSize: 15),
                ),
                DefaultTextStyle.merge(
                  style: theme.typography.caption.copyWith(fontSize: 11, color: p.muted),
                  child: autoSaveSubtitle,
                ),
              ],
            )
          : GlassTitlePill(
              key: const ValueKey<String>('bot-settings-title-pill'),
              title: s.tr('机器人设置', 'Bot Settings'),
              centerSubtitle: true,
              subtitle: autoSaveSubtitle,
            ),
      trailing: embedded
          ? const <Widget>[]
          : <Widget>[
              GlassIconCapsuleButton(
                key: const ValueKey<String>('bot-settings-info-btn'),
                icon: BotSeatIcons.info,
                semanticLabel: s.tr('机器人信息', 'Bot Info'),
                onPressed: () {
                  if (Navigator.of(context).canPop()) {
                    Navigator.of(context).pop();
                  } else {
                    Navigator.of(context).pushReplacementNamed(AppRoutes.botDetailsPath(bot.id));
                  }
                },
              ),
            ],
      children: <Widget>[
        if (_statusNotice != null)
          ShellNotice(
            tone: _statusNoticeError ? NoticeTone.danger : NoticeTone.success,
            message: _statusNotice!,
          ),

        // 1. Avatar picker (78pt preview + camera badge + 5 shapes × 8 colors)
        _AvatarEditor(
          bot: bot,
          imageBytes: controller.avatarBytesFor(bot.avatarUrl),
          shapes: _shapeOrder,
          colors: _colorOrder,
          onTapPhoto: () => _openAvatarPhotoSheet(bot),
          onPickShape: (shape) => _updateAvatar(BotAvatarSpec(bot.avatar.color, shape)),
          onPickColor: (color) => _updateAvatar(BotAvatarSpec(color, bot.avatar.shape)),
        ),

        // 2. Profile (`基本资料`)
        GroupedSection(
          key: const ValueKey<String>('bot-settings-profile-section'),
          header: s.tr('基本资料', 'Profile'),
          children: <Widget>[
            _InlineField(
              label: s.tr('名称', 'Name'),
              controller: _nameCtrl,
              focusNode: _nameFocus,
              fieldKey: const ValueKey<String>('bot-settings-name'),
              placeholder: s.tr('例如：规划助手', 'e.g. Planning Assistant'),
              onChanged: (_) => _queueProfileSave(),
              onSubmitted: (_) => _flushProfileSave(),
            ),
            _InlineField(
              label: s.tr('标签（可选）', 'Label (optional)'),
              controller: _titleCtrl,
              focusNode: _titleFocus,
              fieldKey: const ValueKey<String>('bot-settings-title'),
              placeholder: s.tr('研究、运营、行政', 'Research, marketing, admin'),
              onChanged: (_) => _queueProfileSave(),
              onSubmitted: (_) => _flushProfileSave(),
            ),
            _InlineField(
              label: s.tr('描述', 'Description'),
              controller: _descCtrl,
              focusNode: _descFocus,
              fieldKey: const ValueKey<String>('bot-settings-description'),
              placeholder: s.tr('这个机器人主要负责什么', 'What this bot is for'),
              hint: s.tr('描述该机器人擅长的工作，便于目标规划者分配匹配任务。',
                  'Describe what this bot specializes in so the Outcome planner assigns matching work.'),
              maxLines: 4,
              minLines: 2,
              onChanged: (_) => _queueProfileSave(),
            ),
            _InlineField(
              label: s.tr('身份认知', 'Identity recognition'),
              controller: _identityCtrl,
              focusNode: _identityFocus,
              fieldKey: const ValueKey<String>('bot-settings-identity'),
              placeholder: s.tr('输入机器人的长期角色定位、沟通风格与工作原则…', 'Standing role, tone, and working instructions…'),
              hint: s.tr('机器人的长期角色定位与工作方式指令。', 'The bot\'s role and standing instructions for how it works.'),
              maxLines: 6,
              minLines: 3,
              textSize: 13,
              textColor: p.text2,
              trailingAction: GestureDetector(
                key: const ValueKey<String>('bot-settings-identity-history-btn'),
                behavior: HitTestBehavior.opaque,
                onTap: () => _openIdentityHistorySheet(bot),
                child: Row(
                  mainAxisSize: MainAxisSize.min,
                  children: <Widget>[
                    Icon(BotSeatIcons.rotate, size: 13, color: p.link),
                    const SizedBox(width: 3),
                    Text(
                      s.tr('变更历史', 'Change history'),
                      style: theme.typography.caption
                          .copyWith(fontSize: 11.5, color: p.link, fontWeight: uiWeight(FontWeight.w600)),
                    ),
                  ],
                ),
              ),
              onChanged: (val) {
                if (_identityDraft == null) _identityBase = bot.instructions;
                setState(() {
                  _identityDraft = val == bot.instructions ? null : val;
                });
              },
              extraFooter: identityConflict
                  ? Container(
                      key: const ValueKey<String>('bot-settings-identity-conflict'),
                      margin: const EdgeInsets.only(top: 8),
                      padding: const EdgeInsets.all(10),
                      decoration: BoxDecoration(
                        color: p.danger.withValues(alpha: p.isDark ? 0.16 : 0.09),
                        borderRadius: BorderRadius.circular(10),
                      ),
                      child: Column(
                        crossAxisAlignment: CrossAxisAlignment.stretch,
                        children: <Widget>[
                          Text(
                            s.tr(
                              '机器人刚刚更新了身份认知。请保留草稿覆盖，或放弃草稿使用最新版本。',
                              'The bot just updated its identity recognition. Discard your draft or overwrite with your changes.',
                            ),
                            style: theme.typography.caption.copyWith(color: p.danger),
                          ),
                          const SizedBox(height: 8),
                          Row(
                            mainAxisAlignment: MainAxisAlignment.end,
                            children: <Widget>[
                              InlineCapsuleButton(
                                key: const ValueKey<String>('bot-settings-identity-discard'),
                                label: s.tr('放弃草稿', 'Discard draft'),
                                outlined: true,
                                onPressed: _savingIdentity
                                    ? null
                                    : () {
                                        setState(() {
                                          _identityDraft = null;
                                          _identityBase = bot.instructions;
                                          _identityCtrl.text = bot.instructions;
                                        });
                                      },
                              ),
                              const SizedBox(width: 8),
                              InlineCapsuleButton(
                                key: const ValueKey<String>('bot-settings-identity-overwrite'),
                                label: s.tr('覆盖保存', 'Overwrite'),
                                onPressed: _savingIdentity ? null : () => _saveIdentity(overwrite: true),
                              ),
                            ],
                          ),
                        ],
                      ),
                    )
                  : null,
            ),
            if (!isEnterprise)
              GroupedRow(
                key: const ValueKey<String>('bot-settings-voice-row'),
                title: s.tr('对话音色', 'Conversation voice'),
                subtitle: s.tr('覆盖实时语音回复的默认音色，下次通话生效', 'Overrides the default realtime voice on next call'),
                value: (bot.voice == null || bot.voice!.trim().isEmpty)
                    ? s.tr('跟随服务端默认', 'Follow server default')
                    : bot.voice!.trim(),
                showChevron: true,
                onTap: () => _openVoiceSheet(bot),
              ),
            GroupedRow(
              key: const ValueKey<String>('bot-settings-notifications-row'),
              title: s.tr('消息通知', 'Notifications'),
              trailing: CapsuleToggle(
                key: const ValueKey<String>('bot-settings-notifications-toggle'),
                value: bot.notificationsEnabled,
                semanticLabel: s.tr('消息通知', 'Notifications'),
                onChanged: (checked) => _applyPatch(
                  optimistic: (b) => b.copyWith(notificationsEnabled: checked),
                  serverPatch: <String, Object?>{'notificationsEnabled': checked},
                ),
              ),
            ),
          ],
        ),

        // 3. Model (`模型`) — STRICTLY HIDDEN in Enterprise space (`AGENTS.md`)
        if (!isEnterprise)
          GroupedSection(
            key: const ValueKey<String>('bot-settings-model-section'),
            header: s.tr('模型', 'Model'),
            footer: s.tr('企业空间由 Hub 统一提供模型，此分组与对话音色整体隐藏。',
                'In Enterprise spaces models are centrally managed by Hub; this section and voice are hidden.'),
            children: <Widget>[
              GroupedRow(
                key: const ValueKey<String>('bot-settings-dedicated-model-row'),
                title: s.tr('专属模型', 'Dedicated model'),
                subtitle: s.tr('为此机器人选择适配角色的模型', 'Choose a role-specific model for this bot'),
                value: followGlobal ? s.tr('跟随全局', 'Follow global') : activeModelName,
                showChevron: true,
                onTap: () => _openModelPickerSheet(bot),
              ),
              GroupedRow(
                key: const ValueKey<String>('bot-settings-use-global-row'),
                title: s.tr('使用全局模型', 'Use global model'),
                subtitle: s.tr('清除专属模型，跟随「设置 → 模型」', 'Clear override and follow Settings → Models'),
                trailing: CapsuleToggle(
                  key: const ValueKey<String>('bot-settings-use-global-toggle'),
                  value: followGlobal,
                  semanticLabel: s.tr('使用全局模型', 'Use global model'),
                  onChanged: (useGlobal) {
                    if (useGlobal) {
                      _applyPatch(
                        optimistic: (b) => b.copyWith(
                          clearDedicatedModel: true,
                          model: '',
                          effectiveModelLabel: controller.settings.defaultModel,
                        ),
                        serverPatch: <String, Object?>{'model': null},
                      );
                    } else {
                      final fallback = _modelCatalog.firstOrNull;
                      final providerId = fallback?.providerId ?? 'anthropic';
                      final modelId = fallback?.modelId ?? 'claude-opus-5.5';
                      final modelName = fallback?.modelName ?? 'Claude Opus 5.5';
                      _applyPatch(
                        optimistic: (b) => b.copyWith(
                          modelProviderId: providerId,
                          modelId: modelId,
                          model: modelName,
                          modelReasoning: reasoning,
                          effectiveModelLabel: modelName,
                        ),
                        serverPatch: <String, Object?>{
                          'model': <String, Object?>{
                            'providerId': providerId,
                            'modelId': modelId,
                            'reasoning': reasoning,
                          },
                        },
                      );
                    }
                  },
                ),
              ),
              Padding(
                key: const ValueKey<String>('bot-settings-reasoning-row'),
                padding: const EdgeInsets.fromLTRB(14, 10, 14, 12),
                child: Column(
                  crossAxisAlignment: CrossAxisAlignment.stretch,
                  children: <Widget>[
                    Text(
                      s.tr('推理强度', 'Reasoning effort'),
                      style: theme.typography.rowTitle.copyWith(
                        fontWeight: FontWeight.w400,
                        color: followGlobal ? p.muted : p.text,
                      ),
                    ),
                    if (followGlobal) ...<Widget>[
                      const SizedBox(height: 2),
                      Text(
                        s.tr('需先关闭「使用全局模型」并选择专属模型后可调整',
                            'Turn off "Use global model" and select a dedicated model to customize'),
                        key: const ValueKey<String>('bot-settings-reasoning-disabled-hint'),
                        style: theme.typography.caption,
                      ),
                    ],
                    const SizedBox(height: 6),
                    IgnorePointer(
                      ignoring: followGlobal,
                      child: Opacity(
                        opacity: followGlobal ? 0.45 : 1.0,
                        child: GlassSegmentedControl<String>(
                          key: const ValueKey<String>('bot-settings-reasoning-control'),
                          segments: <GlassSegment<String>>[
                            for (final lvl in _reasoningLevels)
                              GlassSegment<String>(value: lvl, label: _reasoningLabel(lvl, s)),
                          ],
                          selected: reasoning,
                          onChanged: (nextLevel) {
                            if (followGlobal) return;
                            _applyPatch(
                              optimistic: (b) => b.copyWith(modelReasoning: nextLevel),
                              serverPatch: <String, Object?>{
                                'model': <String, Object?>{
                                  'providerId': bot.modelProviderId ?? 'anthropic',
                                  'modelId': bot.modelId ?? bot.model,
                                  'reasoning': nextLevel,
                                },
                              },
                            );
                          },
                        ),
                      ),
                    ),
                  ],
                ),
              ),
              GroupedRow(
                key: const ValueKey<String>('bot-settings-effective-model-row'),
                title: s.tr('当前生效模型', 'Effective model'),
                value: effectiveModelDisplay,
              ),
            ],
          ),

        // 4. Cloud Computer (`云电脑`)
        GroupedSection(
          key: const ValueKey<String>('bot-settings-computer-section'),
          header: s.tr('云电脑', 'Cloud Computer'),
          footer: boundOffline
              ? s.tr(
                  '绑定的云电脑 ${boundComputer.name} 当前离线，任务不会静默回退到其他电脑。',
                  'Assigned computer ${boundComputer.name} is offline; tasks will not silently fall back.',
                )
              : null,
          children: <Widget>[
            GroupedRow(
              key: const ValueKey<String>('bot-settings-computer-row'),
              title: s.tr('绑定的云电脑', 'Assigned computer'),
              subtitle: isEnterprise
                  ? (effectiveComputer?.name ?? s.tr('企业托管云电脑', 'Enterprise managed computer'))
                  : (boundComputer != null
                      ? boundComputer.name
                      : (defaultComputer != null
                          ? s.tr('跟随默认云电脑（${defaultComputer.name}）', 'Follow default (${defaultComputer.name})')
                          : s.tr('跟随默认云电脑', 'Follow default computer'))),
              trailing: effectiveComputer == null
                  ? null
                  : Row(
                      mainAxisSize: MainAxisSize.min,
                      children: <Widget>[
                        Container(
                          width: 6,
                          height: 6,
                          decoration: BoxDecoration(
                            color: effectiveComputer.isOnline ? p.okBright : p.muted,
                            shape: BoxShape.circle,
                          ),
                        ),
                        const SizedBox(width: 4),
                        Text(
                          effectiveComputer.isOnline ? s.tr('在线', 'Online') : s.tr('离线', 'Offline'),
                          style: theme.typography.caption.copyWith(
                            fontSize: 12,
                            color: effectiveComputer.isOnline ? p.ok : p.muted,
                          ),
                        ),
                      ],
                    ),
              showChevron: !isEnterprise,
              onTap: isEnterprise ? null : () => _openComputerPickerSheet(bot, computers),
            ),
          ],
        ),

        // 5. Image Generation (`图片生成`)
        GroupedSection(
          key: const ValueKey<String>('bot-settings-image-gen-section'),
          header: s.tr('图片生成', 'Image Generation'),
          children: <Widget>[
            GroupedRow(
              key: const ValueKey<String>('bot-settings-image-gen-row'),
              title: s.tr('允许生成图片', 'Allow image generation'),
              subtitle: !isEnterprise && bot.imageGenerationEnabled && !controller.settings.imageGenerationEnabled
                  ? s.tr('请先在「设置 → 模型」中配置生图模型。', 'Configure an image model in Settings → Models first.')
                  : s.tr('使用「设置 → 模型」中配置的生图模型', 'Uses the image model configured in Settings → Models'),
              trailing: CapsuleToggle(
                key: const ValueKey<String>('bot-settings-image-gen-toggle'),
                value: bot.imageGenerationEnabled,
                semanticLabel: s.tr('允许生成图片', 'Allow image generation'),
                onChanged: (enabled) => _applyPatch(
                  optimistic: (b) => b.copyWith(imageGenerationEnabled: enabled),
                  serverPatch: <String, Object?>{'imageGenerationEnabled': enabled},
                ),
              ),
            ),
          ],
        ),

        // 6. Automation (`自动化`)
        GroupedSection(
          key: const ValueKey<String>('bot-settings-automation-section'),
          header: s.tr('自动化', 'Automation'),
          children: <Widget>[
            for (final r in routines)
              Opacity(
                opacity: r.enabled ? 1.0 : 0.55,
                child: GroupedRow(
                  key: ValueKey<String>('bot-settings-routine-${r.id}'),
                  icon: (r.schedule.zh.contains('每周') || r.schedule.zh.contains('每月'))
                      ? BotSeatIcons.calendar
                      : BotSeatIcons.clock,
                  title: r.title.resolve(s.locale),
                  subtitle: r.enabled
                      ? r.schedule.resolve(s.locale)
                      : '${r.schedule.resolve(s.locale)} · ${s.tr('已暂停', 'Paused')}',
                  showChevron: true,
                  onTap: () => Navigator.of(context).pushNamed(
                    AppRoutes.routineEditorPath(routineId: r.id, botId: r.botId),
                  ),
                ),
              ),
            GroupedRow(
              key: const ValueKey<String>('bot-settings-new-routine-row'),
              icon: BotSeatIcons.plus,
              title: s.tr('新建定时任务', 'New scheduled task'),
              titleWidget: Text(
                s.tr('新建定时任务', 'New scheduled task'),
                style: theme.typography.rowTitle.copyWith(color: p.link, fontWeight: uiWeight(FontWeight.w600)),
              ),
              onTap: () => Navigator.of(context).pushNamed(AppRoutes.routineEditorPath(botId: bot.id)),
            ),
          ],
        ),

        // 7. Management (`管理`)
        GroupedSection(
          key: const ValueKey<String>('bot-settings-management-section'),
          header: s.tr('管理', 'Management'),
          footer: s.tr('主机器人不可删除。', 'The primary bot cannot be deleted.'),
          children: <Widget>[
            GroupedRow(
              key: const ValueKey<String>('bot-settings-share-template-row'),
              icon: BotSeatIcons.share,
              title: s.tr('分享为模板', 'Share as template'),
              subtitle: s.tr('导出角色设置与定时任务，不含记忆', 'Export role settings and scheduled tasks, without memory'),
              showChevron: true,
              onTap: () => _shareAsTemplate(bot, routines),
            ),
            Opacity(
              opacity: bot.isPrimary ? 0.45 : 1.0,
              child: GroupedRow(
                key: const ValueKey<String>('bot-settings-delete-row'),
                icon: BotSeatIcons.trash,
                iconColor: p.danger,
                title: s.tr('删除机器人', 'Delete bot'),
                destructive: true,
                onTap: bot.isPrimary ? null : () => _confirmDeleteBot(bot),
              ),
            ),
          ],
        ),
      ],
    );
  }
}

/// Avatar hero editor matching `07-bot-settings.html` (`.avedit`).
class _AvatarEditor extends StatelessWidget {
  const _AvatarEditor({
    required this.bot,
    required this.imageBytes,
    required this.shapes,
    required this.colors,
    required this.onTapPhoto,
    required this.onPickShape,
    required this.onPickColor,
  });

  final BotProfile bot;
  final Uint8List? imageBytes;
  final List<BotAvatarShape> shapes;
  final List<BotAvatarColor> colors;
  final VoidCallback onTapPhoto;
  final ValueChanged<BotAvatarShape> onPickShape;
  final ValueChanged<BotAvatarColor> onPickColor;

  @override
  Widget build(BuildContext context) {
    final p = BotSeatTheme.of(context).palette;
    final s = S.of(context);

    return Padding(
      padding: const EdgeInsets.only(top: 2, bottom: 4),
      child: Column(
        children: <Widget>[
          SizedBox(
            width: 84,
            height: 84,
            child: Stack(
              clipBehavior: Clip.none,
              alignment: Alignment.center,
              children: <Widget>[
                Container(
                  width: 78,
                  height: 78,
                  decoration: BoxDecoration(
                    color: p.settingsSurface,
                    borderRadius: BorderRadius.circular(24),
                    border: Border.all(color: p.settingsBorder, width: 0.5),
                  ),
                  alignment: Alignment.center,
                  child: BotAvatar(
                    spec: bot.avatar,
                    size: 62,
                    imageBytes: imageBytes,
                    semanticLabel: bot.name.resolve(s.locale),
                  ),
                ),
                Positioned(
                  right: -2,
                  bottom: -2,
                  child: Semantics(
                    button: true,
                    label: s.tr('更换照片头像', 'Change avatar photo'),
                    child: GestureDetector(
                      key: const ValueKey<String>('bot-settings-avatar-photo-btn'),
                      behavior: HitTestBehavior.opaque,
                      onTap: () {
                        playHaptic(HapticEffect.lightTap);
                        onTapPhoto();
                      },
                      child: Container(
                        width: 26,
                        height: 26,
                        decoration: BoxDecoration(
                          color: p.primary,
                          shape: BoxShape.circle,
                          border: Border.all(color: p.settingsBackground, width: 2.5),
                        ),
                        child: Icon(BotSeatIcons.camera, size: 13, color: p.onPrimary),
                      ),
                    ),
                  ),
                ),
              ],
            ),
          ),
          const SizedBox(height: 10),
          Row(
            mainAxisAlignment: MainAxisAlignment.center,
            children: <Widget>[
              for (var i = 0; i < shapes.length; i++) ...<Widget>[
                if (i > 0) const SizedBox(width: 8),
                GestureDetector(
                  key: ValueKey<String>('bot-settings-shape-${shapes[i].name}'),
                  behavior: HitTestBehavior.opaque,
                  onTap: () {
                    playHaptic(HapticEffect.selection);
                    onPickShape(shapes[i]);
                  },
                  child: Container(
                    width: 38,
                    height: 38,
                    decoration: BoxDecoration(
                      color: p.settingsSurface,
                      borderRadius: BorderRadius.circular(11),
                      border: Border.all(
                        color: bot.avatar.shape == shapes[i] ? p.text : p.settingsBorder,
                        width: bot.avatar.shape == shapes[i] ? 1.8 : 0.5,
                      ),
                    ),
                    alignment: Alignment.center,
                    child: BotAvatar(spec: BotAvatarSpec(bot.avatar.color, shapes[i]), size: 28),
                  ),
                ),
              ],
            ],
          ),
          const SizedBox(height: 10),
          Row(
            mainAxisAlignment: MainAxisAlignment.center,
            children: <Widget>[
              for (var i = 0; i < colors.length; i++) ...<Widget>[
                if (i > 0) const SizedBox(width: 10),
                GestureDetector(
                  key: ValueKey<String>('bot-settings-color-${colors[i].name}'),
                  behavior: HitTestBehavior.opaque,
                  onTap: () {
                    playHaptic(HapticEffect.selection);
                    onPickColor(colors[i]);
                  },
                  child: Container(
                    width: 28,
                    height: 28,
                    padding: const EdgeInsets.all(2.5),
                    decoration: BoxDecoration(
                      shape: BoxShape.circle,
                      border: Border.all(
                        color: bot.avatar.color == colors[i] ? p.text : const Color(0x00000000),
                        width: 1.8,
                      ),
                    ),
                    child: DecoratedBox(
                      decoration: BoxDecoration(
                        shape: BoxShape.circle,
                        gradient: LinearGradient(
                          begin: Alignment.topCenter,
                          end: Alignment.bottomCenter,
                          colors: <Color>[colors[i].stops.first, colors[i].stops.last],
                        ),
                      ),
                    ),
                  ),
                ),
              ],
            ],
          ),
        ],
      ),
    );
  }
}

/// Grouped inline field matching `.field` in `07-bot-settings.html`.
class _InlineField extends StatelessWidget {
  const _InlineField({
    required this.label,
    required this.controller,
    required this.focusNode,
    required this.placeholder,
    this.fieldKey,
    this.hint,
    this.maxLines = 1,
    this.minLines,
    this.textSize = 14.5,
    this.textColor,
    this.trailingAction,
    this.onChanged,
    this.onSubmitted,
    this.extraFooter,
  });

  final String label;
  final TextEditingController controller;
  final FocusNode focusNode;
  final String placeholder;
  final Key? fieldKey;
  final String? hint;
  final int maxLines;
  final int? minLines;
  final double textSize;
  final Color? textColor;
  final Widget? trailingAction;
  final ValueChanged<String>? onChanged;
  final ValueChanged<String>? onSubmitted;
  final Widget? extraFooter;

  @override
  Widget build(BuildContext context) {
    final theme = BotSeatTheme.of(context);
    final p = theme.palette;
    final style = theme.typography.body.copyWith(
      fontSize: textSize,
      height: 1.42,
      color: textColor ?? p.text,
    );
    return GestureDetector(
      behavior: HitTestBehavior.opaque,
      onTap: focusNode.requestFocus,
      child: Padding(
        padding: const EdgeInsets.fromLTRB(14, 9, 14, 10),
        child: Column(
          crossAxisAlignment: CrossAxisAlignment.start,
          mainAxisSize: MainAxisSize.min,
          children: <Widget>[
            Row(
              children: <Widget>[
                Text(label, style: theme.typography.caption.copyWith(fontSize: 11.5, color: p.muted)),
                const Spacer(),
                if (trailingAction != null) trailingAction!,
              ],
            ),
            const SizedBox(height: 2),
            Stack(
              children: <Widget>[
                ValueListenableBuilder<TextEditingValue>(
                  valueListenable: controller,
                  builder: (_, val, __) => val.text.isEmpty
                      ? Text(placeholder,
                          style: style.copyWith(color: p.faint), maxLines: 1, overflow: TextOverflow.ellipsis)
                      : const SizedBox.shrink(),
                ),
                KeyedSubtree(
                  key: fieldKey,
                  child: BotSeatTextInput(
                    controller: controller,
                    focusNode: focusNode,
                    style: style,
                    maxLines: maxLines,
                    minLines: minLines,
                    onChanged: onChanged,
                    onSubmitted: onSubmitted,
                  ),
                ),
              ],
            ),
            if (hint != null) ...<Widget>[
              const SizedBox(height: 3),
              Text(hint!, style: theme.typography.caption.copyWith(fontSize: 11, color: p.muted, height: 1.4)),
            ],
            if (extraFooter != null) extraFooter!,
          ],
        ),
      ),
    );
  }
}
