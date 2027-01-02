import 'package:botseat_mobile/router/app_routes.dart';
import 'package:botseat_mobile/state/app_state.dart';
import 'package:flutter/services.dart';
import 'package:flutter/widgets.dart';

import 'tablet_shell_controller.dart';

class _ToggleSidebarIntent extends Intent {
  const _ToggleSidebarIntent();
}

class _ToggleInspectorIntent extends Intent {
  const _ToggleInspectorIntent();
}

class _GlobalSearchIntent extends Intent {
  const _GlobalSearchIntent();
}

class _NewConversationIntent extends Intent {
  const _NewConversationIntent();
}

class _OpenSettingsIntent extends Intent {
  const _OpenSettingsIntent();
}

class _OpenOutcomesIntent extends Intent {
  const _OpenOutcomesIntent();
}

class _PrevConversationIntent extends Intent {
  const _PrevConversationIntent();
}

class _NextConversationIntent extends Intent {
  const _NextConversationIntent();
}

class _DismissOverlayIntent extends Intent {
  const _DismissOverlayIntent();
}

class _StopGenerationIntent extends Intent {
  const _StopGenerationIntent();
}

/// Hardware keyboard shortcuts wrapper for the iPad / tablet workspace shell,
/// aligned with `apps/desktop/src/lib/shortcuts.ts` (`DEFAULT_IN_APP_SHORTCUTS`).
///
/// Supports both `Cmd` (iPadOS Magic Keyboard) and `Ctrl` (Android / external PC keyboards).
class TabletKeyboardShortcuts extends StatelessWidget {
  const TabletKeyboardShortcuts({
    super.key,
    required this.shell,
    required this.controller,
    required this.child,
    this.onStopGeneration,
    this.onDismissOverlay,
  });

  final TabletShellController shell;
  final AppController controller;
  final Widget child;
  final VoidCallback? onStopGeneration;
  final VoidCallback? onDismissOverlay;

  static final Map<ShortcutActivator, Intent> _shortcuts = <ShortcutActivator, Intent>{
    // Cmd/Ctrl + \ : toggle left sidebar
    const SingleActivator(LogicalKeyboardKey.backslash, meta: true): const _ToggleSidebarIntent(),
    const SingleActivator(LogicalKeyboardKey.backslash, control: true): const _ToggleSidebarIntent(),
    // Cmd/Ctrl + Shift + I : toggle right inspector
    const SingleActivator(LogicalKeyboardKey.keyI, meta: true, shift: true): const _ToggleInspectorIntent(),
    const SingleActivator(LogicalKeyboardKey.keyI, control: true, shift: true): const _ToggleInspectorIntent(),
    // Cmd/Ctrl + K : global message search
    const SingleActivator(LogicalKeyboardKey.keyK, meta: true): const _GlobalSearchIntent(),
    const SingleActivator(LogicalKeyboardKey.keyK, control: true): const _GlobalSearchIntent(),
    // Cmd/Ctrl + N : new conversation
    const SingleActivator(LogicalKeyboardKey.keyN, meta: true): const _NewConversationIntent(),
    const SingleActivator(LogicalKeyboardKey.keyN, control: true): const _NewConversationIntent(),
    // Cmd/Ctrl + , : open settings
    const SingleActivator(LogicalKeyboardKey.comma, meta: true): const _OpenSettingsIntent(),
    const SingleActivator(LogicalKeyboardKey.comma, control: true): const _OpenSettingsIntent(),
    // Cmd/Ctrl + Shift + G : open outcomes workspace
    const SingleActivator(LogicalKeyboardKey.keyG, meta: true, shift: true): const _OpenOutcomesIntent(),
    const SingleActivator(LogicalKeyboardKey.keyG, control: true, shift: true): const _OpenOutcomesIntent(),
    // Cmd/Ctrl + [ / ] : previous / next conversation
    const SingleActivator(LogicalKeyboardKey.bracketLeft, meta: true): const _PrevConversationIntent(),
    const SingleActivator(LogicalKeyboardKey.bracketLeft, control: true): const _PrevConversationIntent(),
    const SingleActivator(LogicalKeyboardKey.bracketRight, meta: true): const _NextConversationIntent(),
    const SingleActivator(LogicalKeyboardKey.bracketRight, control: true): const _NextConversationIntent(),
    // Cmd/Ctrl + Shift + . : stop active generation
    const SingleActivator(LogicalKeyboardKey.period, meta: true, shift: true): const _StopGenerationIntent(),
    const SingleActivator(LogicalKeyboardKey.period, control: true, shift: true): const _StopGenerationIntent(),
    // Escape : layered dismiss (or stop generation when no overlay is open)
    const SingleActivator(LogicalKeyboardKey.escape): const _DismissOverlayIntent(),
  };

  @override
  Widget build(BuildContext context) {
    return Shortcuts(
      shortcuts: _shortcuts,
      child: Actions(
        actions: <Type, Action<Intent>>{
          _ToggleSidebarIntent: CallbackAction<_ToggleSidebarIntent>(
            onInvoke: (_) {
              shell.toggleSidebar();
              return null;
            },
          ),
          _ToggleInspectorIntent: CallbackAction<_ToggleInspectorIntent>(
            onInvoke: (_) {
              if (shell.activeSection == TabletWorkspaceSection.chat) {
                shell.toggleInspector();
              }
              return null;
            },
          ),
          _GlobalSearchIntent: CallbackAction<_GlobalSearchIntent>(
            onInvoke: (_) {
              Navigator.of(context).pushNamed(AppRoutes.messageSearch);
              return null;
            },
          ),
          _NewConversationIntent: CallbackAction<_NewConversationIntent>(
            onInvoke: (_) {
              Navigator.of(context).pushNamed(AppRoutes.conversationCreate);
              return null;
            },
          ),
          _OpenSettingsIntent: CallbackAction<_OpenSettingsIntent>(
            onInvoke: (_) {
              shell.openSettings();
              return null;
            },
          ),
          _OpenOutcomesIntent: CallbackAction<_OpenOutcomesIntent>(
            onInvoke: (_) {
              shell.openOutcomes();
              return null;
            },
          ),
          _PrevConversationIntent: CallbackAction<_PrevConversationIntent>(
            onInvoke: (_) {
              shell.selectAdjacentConversation(controller, delta: -1);
              return null;
            },
          ),
          _NextConversationIntent: CallbackAction<_NextConversationIntent>(
            onInvoke: (_) {
              shell.selectAdjacentConversation(controller, delta: 1);
              return null;
            },
          ),
          _StopGenerationIntent: CallbackAction<_StopGenerationIntent>(
            onInvoke: (_) {
              if (onStopGeneration != null) {
                onStopGeneration!();
              } else {
                shell.invokeStopGeneration();
              }
              return null;
            },
          ),
          _DismissOverlayIntent: CallbackAction<_DismissOverlayIntent>(
            onInvoke: (_) {
              if (onDismissOverlay != null) {
                onDismissOverlay!();
                return null;
              }
              if (shell.canPopInspector) {
                shell.popInspectorSubRoute();
              } else if (shell.inspectorOpen) {
                shell.setInspectorOpen(false);
              } else {
                shell.invokeStopGeneration();
              }
              return null;
            },
          ),
        },
        child: Focus(
          autofocus: true,
          canRequestFocus: true,
          child: child,
        ),
      ),
    );
  }
}
