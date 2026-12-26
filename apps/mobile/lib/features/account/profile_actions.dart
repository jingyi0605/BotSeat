import 'dart:async';

import 'package:botseat_mobile/design_system/design_system.dart';
import 'package:botseat_mobile/l10n/app_strings.dart';
import 'package:botseat_mobile/live/live_backend_service.dart';
import 'package:botseat_mobile/state/app_state.dart';
import 'package:flutter/services.dart';
import 'package:flutter/widgets.dart';
import 'package:image_picker/image_picker.dart';

import '../outcomes/widgets/workspace_kit.dart';

/// Maximum display-name length, matching the server (`DISPLAY_NAME_MAX_CHARS`).
const int kDisplayNameMaxChars = 40;

/// A photo chosen for the user avatar.
typedef ProfilePhotoPick = ({Uint8List bytes, String mimeType});

/// Picks an avatar photo from the gallery or camera; returns null when cancelled.
typedef ProfilePhotoPicker = Future<ProfilePhotoPick?> Function({required bool camera});

/// Test seam: widget tests replace the platform picker.
@visibleForTesting
ProfilePhotoPicker? profilePhotoPickerOverride;

Future<ProfilePhotoPick?> _pickProfilePhoto({required bool camera}) async {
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

/// Profile actions for the active-account card. The account name (`@username`) is immutable; only
/// the display name and avatar can be changed. Each returns an error message, or null on success/cancel.
Future<String?> _editProfileText(
  BuildContext context, {
  required String title,
  required String hint,
  required String initial,
  required bool allowEmpty,
  required Future<void> Function(LiveBackendService? live, AppController controller, String value) save,
}) async {
  final controller = AppScope.read(context);
  final live = LiveBackendService.maybeOf(controller);
  final s = S.of(context);
  final next = await showLiquidGlassSheet<String>(
    context: context,
    detents: const <double>[0.4],
    builder: (sheetCtx) => _NameEditorSheet(title: title, hint: hint, initial: initial, allowEmpty: allowEmpty),
  );
  if (next == null || next == initial) return null;
  try {
    await save(live != null && controller.isLive ? live : null, controller, next);
    return null;
  } catch (err) {
    return _saveError(s, err);
  }
}

String _saveError(S s, Object err) {
  final text = FfiSignInDelegate.formatMobileError(err);
  // A server from before the profile routes answers 404/405 for them.
  if (text.contains('404') || text.contains('405') || text.toLowerCase().contains('not_found')) {
    return s.tr('当前服务端版本过旧，不支持保存个人资料，请升级服务端后重试。',
        'This server is too old to save profiles. Update the server and try again.');
  }
  return '${s.tr('保存失败：', 'Save failed: ')}$text';
}

/// Edits the display name (shown in the app).
Future<String?> editDisplayName(BuildContext context) {
  final s = S.of(context);
  return _editProfileText(
    context,
    title: s.tr('用户名', 'Username'),
    hint: s.tr('设置你在应用中显示的名称（1–$kDisplayNameMaxChars 个字符）。',
        'The name shown for you in the app (1–$kDisplayNameMaxChars characters).'),
    initial: AppScope.read(context).user?.displayName ?? '',
    allowEmpty: false,
    save: (live, controller, v) async {
      if (live != null) {
        await live.updateProfile(displayName: v);
      } else {
        controller.updateUserProfile(displayName: v);
      }
    },
  );
}

/// Edits how bots address the user; empty clears it so bots fall back to the display name.
Future<String?> editAddressName(BuildContext context) {
  final s = S.of(context);
  return _editProfileText(
    context,
    title: s.tr('机器人称呼你', 'What bots call you'),
    hint: s.tr('机器人会用这个称呼和你交流；留空则使用用户名。',
        'Bots use this to address you; leave empty to use your username.'),
    initial: AppScope.read(context).user?.addressName ?? '',
    allowEmpty: true,
    save: (live, controller, v) async {
      if (live != null) {
        await live.updateProfile(addressName: v);
      } else {
        controller.updateUserProfile(addressName: v.isEmpty ? null : v, clearAddressName: v.isEmpty);
      }
    },
  );
}

Future<String?> changeAvatar(BuildContext context) async {
  final controller = AppScope.read(context);
  final live = LiveBackendService.maybeOf(controller);
  final s = S.of(context);
  final hasPhoto = controller.user?.avatarUrl?.isNotEmpty == true;
  final action = await showOptionSheet<String>(
    context,
    title: s.tr('用户头像', 'User Avatar'),
    message: s.tr('上传一张照片作为你的头像。', 'Upload a photo to use as your avatar.'),
    options: <SheetOption<String>>[
      SheetOption<String>(value: 'gallery', label: s.tr('从相册选择', 'Choose from gallery'), icon: BotSeatIcons.photo),
      SheetOption<String>(value: 'camera', label: s.tr('拍照', 'Take a photo'), icon: BotSeatIcons.camera),
      if (hasPhoto)
        SheetOption<String>(
          value: 'remove',
          label: s.tr('移除头像', 'Remove avatar'),
          icon: BotSeatIcons.trash,
          destructive: true,
        ),
    ],
  );
  if (action == null || !context.mounted) return null;
  try {
    if (action == 'remove') {
      if (live != null && controller.isLive) {
        await live.deleteProfileAvatar();
      } else {
        controller.updateUserProfile(clearAvatarUrl: true);
      }
      return null;
    }
    final picked = await (profilePhotoPickerOverride ?? _pickProfilePhoto)(camera: action == 'camera');
    if (picked == null || live == null) return null;
    await live.uploadProfileAvatar(picked.bytes, picked.mimeType);
    return null;
  } catch (err) {
    return _saveError(s, err);
  }
}

class _NameEditorSheet extends StatefulWidget {
  const _NameEditorSheet({required this.title, required this.hint, required this.initial, required this.allowEmpty});

  final String title;
  final String hint;
  final String initial;
  final bool allowEmpty;

  @override
  State<_NameEditorSheet> createState() => _NameEditorSheetState();
}

class _NameEditorSheetState extends State<_NameEditorSheet> {
  late final TextEditingController _ctrl = TextEditingController(text: widget.initial);
  final FocusNode _focus = FocusNode();

  @override
  void dispose() {
    _ctrl.dispose();
    _focus.dispose();
    super.dispose();
  }

  void _submit() {
    final value = _ctrl.text.trim();
    if ((value.isEmpty && !widget.allowEmpty) || value.runes.length > kDisplayNameMaxChars) return;
    Navigator.of(context).pop(value);
  }

  @override
  Widget build(BuildContext context) {
    final s = S.of(context);
    final theme = BotSeatTheme.of(context);
    final p = theme.palette;
    return Padding(
      padding: EdgeInsets.fromLTRB(20, 8, 20, 24 + MediaQuery.viewInsetsOf(context).bottom),
      child: Column(
        mainAxisSize: MainAxisSize.min,
        crossAxisAlignment: CrossAxisAlignment.stretch,
        children: <Widget>[
          Text(widget.title, style: theme.typography.pageTitle),
          const SizedBox(height: 4),
          Text(widget.hint, style: theme.typography.caption),
          const SizedBox(height: 14),
          Container(
            key: const ValueKey<String>('profile-name-field'),
            height: 44,
            padding: const EdgeInsets.symmetric(horizontal: 12),
            alignment: Alignment.centerLeft,
            decoration: BoxDecoration(color: p.surface, borderRadius: BorderRadius.circular(11)),
            child: BotSeatTextInput(
              controller: _ctrl,
              focusNode: _focus,
              autofocus: true,
              style: theme.typography.body.copyWith(color: p.text),
              textInputAction: TextInputAction.done,
              onSubmitted: (_) => _submit(),
            ),
          ),
          const SizedBox(height: 16),
          Row(
            children: <Widget>[
              Expanded(
                child: PrimaryActionPill(
                  label: s.cancel,
                  secondary: true,
                  expand: true,
                  onPressed: () => Navigator.of(context).pop(),
                ),
              ),
              const SizedBox(width: 10),
              Expanded(
                child: PrimaryActionPill(
                  key: const ValueKey<String>('profile-name-save'),
                  label: s.tr('保存', 'Save'),
                  expand: true,
                  onPressed: _submit,
                ),
              ),
            ],
          ),
        ],
      ),
    );
  }
}
