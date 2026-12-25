import 'package:botseat_mobile/design_system/design_system.dart';
import 'package:botseat_mobile/l10n/app_strings.dart';
import 'package:botseat_mobile/state/app_state.dart';
import 'package:flutter/widgets.dart';

import '../settings/shell_kit.dart';

/// `/bot/:id/settings` — Bot settings (`07-bot-settings.html`, `tasks.md` 3.5).
/// STRICT ENTERPRISE RULE (`AGENTS.md`): In Enterprise space, completely hides
/// the entire Model group, reasoning selector, voice model, and image model.
class BotSettingsScreen extends StatefulWidget {
  const BotSettingsScreen({super.key, required this.botId});

  final String botId;

  @override
  State<BotSettingsScreen> createState() => _BotSettingsScreenState();
}

class _BotSettingsScreenState extends State<BotSettingsScreen> {
  late TextEditingController _nameCtrl;
  late TextEditingController _bioCtrl;
  late TextEditingController _identityCtrl;
  late BotAvatarSpec _avatar;
  bool _initialized = false;
  bool _followGlobalModel = true;
  String _reasoning = 'high';
  bool _notificationsEnabled = true;

  @override
  void didChangeDependencies() {
    super.didChangeDependencies();
    if (_initialized) return;
    _initialized = true;
    final controller = AppScope.of(context);
    final locale = S.of(context).locale;
    final bot = controller.botById(widget.botId) ?? controller.bots.first;
    _nameCtrl = TextEditingController(text: bot.name.resolve(locale));
    _bioCtrl = TextEditingController(text: bot.description.resolve(locale));
    _identityCtrl = TextEditingController(
      text: locale == AppLocale.zh
          ? '你是一位严谨务实的专业助手，先给结论再附依据与可执行步骤。'
          : 'You are a rigorous specialist assistant. Lead with conclusions, evidence, and actionable steps.',
    );
    _avatar = bot.avatar;
  }

  @override
  void dispose() {
    _nameCtrl.dispose();
    _bioCtrl.dispose();
    _identityCtrl.dispose();
    super.dispose();
  }

  void _save(AppController controller) {
    final bot = controller.botById(widget.botId) ?? controller.bots.first;
    final name = _nameCtrl.text.trim();
    controller.updateBot(
      bot.copyWith(
        name: name.isEmpty ? bot.name : LocalizedText.same(name),
        description: LocalizedText.same(_bioCtrl.text.trim()),
        avatar: _avatar,
      ),
    );
    Navigator.of(context).maybePop();
  }

  @override
  Widget build(BuildContext context) {
    final controller = AppScope.of(context);
    final s = S.of(context);
    final theme = BotSeatTheme.of(context);
    final p = theme.palette;
    final showModels = controller.modelSettingsVisible;

    return ShellPage(
      title: s.tr('机器人设置', 'Bot Settings'),
      leading: GlassTextCapsuleButton(
        label: s.cancel,
        onPressed: () => Navigator.of(context).maybePop(),
      ),
      showBack: false,
      trailing: <Widget>[
        GlassTextCapsuleButton(
          key: const ValueKey<String>('bot-settings-save'),
          label: s.save,
          onPressed: () => _save(controller),
        ),
      ],
      children: <Widget>[
        // Avatar shape & color editor (5 shapes × 8 colors)
        GroupedSection(
          header: s.tr('形象与头像', 'AVATAR'),
          children: <Widget>[
            Padding(
              padding: const EdgeInsets.all(16),
              child: Column(
                children: <Widget>[
                  BotAvatar(spec: _avatar, size: 68),
                  const SizedBox(height: 14),
                  Row(
                    mainAxisAlignment: MainAxisAlignment.spaceEvenly,
                    children: <Widget>[
                      for (final shape in BotAvatarShape.values)
                        GestureDetector(
                          onTap: () => setState(() => _avatar = BotAvatarSpec(_avatar.color, shape)),
                          child: Container(
                            padding: const EdgeInsets.all(5),
                            decoration: BoxDecoration(
                              borderRadius: BorderRadius.circular(12),
                              border: Border.all(
                                color: _avatar.shape == shape ? p.primary : const Color(0x00000000),
                                width: 1.5,
                              ),
                            ),
                            child: BotAvatar(spec: BotAvatarSpec(_avatar.color, shape), size: 34),
                          ),
                        ),
                    ],
                  ),
                  const SizedBox(height: 12),
                  Row(
                    mainAxisAlignment: MainAxisAlignment.spaceEvenly,
                    children: <Widget>[
                      for (final color in BotAvatarColor.values)
                        GestureDetector(
                          onTap: () => setState(() => _avatar = BotAvatarSpec(color, _avatar.shape)),
                          child: Container(
                            width: 26,
                            height: 26,
                            decoration: BoxDecoration(
                              color: color.body,
                              shape: BoxShape.circle,
                              border: Border.all(
                                color: _avatar.color == color ? p.text : const Color(0x00000000),
                                width: 2,
                              ),
                            ),
                          ),
                        ),
                    ],
                  ),
                ],
              ),
            ),
          ],
        ),
        const SizedBox(height: 10),
        ShellTextField(
          label: s.tr('名称', 'NAME'),
          controller: _nameCtrl,
          placeholder: s.tr('名称', 'Name'),
          fieldKey: const ValueKey<String>('bot-settings-name'),
        ),
        ShellTextField(
          label: s.tr('一句话简介', 'DESCRIPTION'),
          controller: _bioCtrl,
          placeholder: s.tr('一句话简介', 'Short description'),
        ),
        ShellTextField(
          label: s.tr('身份认知与指令', 'IDENTITY & INSTRUCTIONS'),
          controller: _identityCtrl,
          placeholder: s.tr('身份与职责说明', 'Identity and responsibilities'),
          maxLines: 6,
          minLines: 3,
        ),
        if (showModels) ...<Widget>[
          GroupedSection(
            key: const ValueKey<String>('bot-settings-model-section'),
            header: s.tr('模型与推理强度', 'MODEL & REASONING'),
            children: <Widget>[
              GroupedRow(
                title: s.tr('跟随全局默认模型', 'Follow global default model'),
                trailing: CapsuleToggle(
                  value: _followGlobalModel,
                  onChanged: (v) => setState(() => _followGlobalModel = v),
                ),
              ),
              if (!_followGlobalModel)
                GroupedRow(
                  title: s.tr('专属模型', 'Dedicated model'),
                  value: 'Claude Opus 4.6',
                  showChevron: true,
                ),
              Padding(
                padding: const EdgeInsets.fromLTRB(14, 8, 14, 12),
                child: GlassSegmentedControl<String>(
                  segments: <GlassSegment<String>>[
                    GlassSegment<String>(value: 'off', label: s.tr('关', 'Off')),
                    GlassSegment<String>(value: 'low', label: s.tr('低', 'Low')),
                    GlassSegment<String>(value: 'mid', label: s.tr('中', 'Med')),
                    GlassSegment<String>(value: 'high', label: s.tr('高', 'High')),
                    GlassSegment<String>(value: 'max', label: s.tr('极高', 'Max')),
                  ],
                  selected: _reasoning,
                  onChanged: (v) => setState(() => _reasoning = v),
                ),
              ),
            ],
          ),
          GroupedSection(
            key: const ValueKey<String>('bot-settings-voice-image-section'),
            header: s.tr('语音与图片模型', 'VOICE & IMAGE MODELS'),
            children: <Widget>[
              GroupedRow(title: s.tr('实时语音模型', 'Realtime Voice Model'), value: 'Nova Natural', showChevron: true),
              GroupedRow(title: s.tr('生图模型', 'Image Generation Model'), value: 'Nano Banana', showChevron: true),
            ],
          ),
        ],
        GroupedSection(
          header: s.tr('通知与管理', 'NOTIFICATIONS & MANAGEMENT'),
          children: <Widget>[
            GroupedRow(
              title: s.tr('允许主动推送提醒', 'Allow proactive notifications'),
              trailing: CapsuleToggle(
                value: _notificationsEnabled,
                onChanged: (v) => setState(() => _notificationsEnabled = v),
              ),
            ),
            GroupedRow(title: s.tr('清空历史对话', 'Clear chat history'), destructive: true, onTap: () {}),
            GroupedRow(title: s.tr('归档机器人', 'Archive bot'), onTap: () {}),
            GroupedRow(title: s.tr('删除机器人', 'Delete bot'), destructive: true, onTap: () {}),
          ],
        ),
      ],
    );
  }
}
