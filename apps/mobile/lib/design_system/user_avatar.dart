import 'dart:typed_data';

import 'package:flutter/widgets.dart';

import 'theme_tokens.dart';

/// Round profile avatar: the uploaded photo when [imageBytes] is available, otherwise the
/// user's initial on the primary color.
class UserAvatarCircle extends StatelessWidget {
  const UserAvatarCircle({super.key, required this.initial, this.imageBytes, this.size = 40, this.fontSize});

  final String initial;
  final Uint8List? imageBytes;
  final double size;
  final double? fontSize;

  @override
  Widget build(BuildContext context) {
    final theme = BotSeatTheme.of(context);
    final p = theme.palette;
    final bytes = imageBytes;
    return Container(
      width: size,
      height: size,
      alignment: Alignment.center,
      clipBehavior: Clip.antiAlias,
      decoration: BoxDecoration(color: p.primary, shape: BoxShape.circle),
      child: bytes != null && bytes.isNotEmpty
          ? Image.memory(bytes, width: size, height: size, fit: BoxFit.cover, gaplessPlayback: true)
          : Text(initial, style: theme.typography.rowTitle.copyWith(color: p.onPrimary, fontSize: fontSize)),
    );
  }
}
