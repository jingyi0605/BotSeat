import 'package:flutter/widgets.dart';

/// Maximum number of simultaneously active real-time blur surfaces per screen
/// (design.md §3.2.1). A row of capsules sharing one backdrop counts as one.
const int kMaxLiveGlassSurfaces = 3;

/// Reported (debug builds only) when a screen mounts more live blur surfaces
/// than its budget allows.
class GlassBudgetExceededError extends AssertionError {
  GlassBudgetExceededError(int active, int max, List<String> labels)
      : super(
          'Liquid glass budget exceeded: $active live blur surfaces are mounted '
          'in one GlassBudgetScope (max $max).\n'
          'Active surfaces: ${labels.join(', ')}.\n'
          'List rows and cards must use GlassTier.subtle / GlassTier.card, and '
          'capsules on the same row must share one GlassSharedBackdrop.',
        );
}

/// Tracks live blur surfaces registered within one screen.
class GlassBudgetRegistry extends ChangeNotifier {
  GlassBudgetRegistry({this.maxLiveSurfaces = kMaxLiveGlassSurfaces});

  final int maxLiveSurfaces;
  final Map<Object, String> _active = <Object, String>{};

  int get activeCount => _active.length;
  List<String> get activeLabels => List<String>.unmodifiable(_active.values);
  bool get isOverBudget => _active.length > maxLiveSurfaces;

  /// Registers [token]. In debug mode, exceeding the budget reports a
  /// [GlassBudgetExceededError] through [FlutterError.reportError], which
  /// fails widget tests immediately.
  void register(Object token, {String label = 'glass'}) {
    if (_active.containsKey(token)) {
      _active[token] = label;
      return;
    }
    _active[token] = label;
    assert(() {
      if (_active.length > maxLiveSurfaces) {
        FlutterError.reportError(
          FlutterErrorDetails(
            exception: GlassBudgetExceededError(_active.length, maxLiveSurfaces, activeLabels),
            library: 'botseat design system',
            context: ErrorDescription('while registering live glass surface "$label"'),
          ),
        );
      }
      return true;
    }());
    _notifySafely();
  }

  void unregister(Object token) {
    if (_active.remove(token) != null) _notifySafely();
  }

  void _notifySafely() {
    // Registration happens during build; defer listeners to avoid
    // setState-during-build in diagnostic overlays.
    if (_disposed) return;
    WidgetsBinding.instance.addPostFrameCallback((_) {
      if (!_disposed && hasListeners) notifyListeners();
    });
  }

  bool _disposed = false;

  @override
  void dispose() {
    _disposed = true;
    super.dispose();
  }
}

/// Wrap each screen (route body) in a [GlassBudgetScope] so its floating /
/// overlay glass surfaces are counted against the per-screen budget.
class GlassBudgetScope extends StatefulWidget {
  const GlassBudgetScope({
    super.key,
    required this.child,
    this.maxLiveSurfaces = kMaxLiveGlassSurfaces,
    this.registry,
  });

  final Widget child;
  final int maxLiveSurfaces;

  /// Optional externally owned registry (tests / diagnostics).
  final GlassBudgetRegistry? registry;

  /// Nearest registry without creating a rebuild dependency.
  static GlassBudgetRegistry? maybeOf(BuildContext context) {
    return context.getInheritedWidgetOfExactType<_GlassBudgetInherited>()?.registry;
  }

  @override
  State<GlassBudgetScope> createState() => _GlassBudgetScopeState();
}

class _GlassBudgetScopeState extends State<GlassBudgetScope> {
  late GlassBudgetRegistry _owned = GlassBudgetRegistry(maxLiveSurfaces: widget.maxLiveSurfaces);

  GlassBudgetRegistry get _registry => widget.registry ?? _owned;

  @override
  void didUpdateWidget(GlassBudgetScope oldWidget) {
    super.didUpdateWidget(oldWidget);
    if (oldWidget.maxLiveSurfaces != widget.maxLiveSurfaces && widget.registry == null) {
      _owned.dispose();
      _owned = GlassBudgetRegistry(maxLiveSurfaces: widget.maxLiveSurfaces);
    }
  }

  @override
  void dispose() {
    _owned.dispose();
    super.dispose();
  }

  @override
  Widget build(BuildContext context) {
    return _GlassBudgetInherited(registry: _registry, child: widget.child);
  }
}

class _GlassBudgetInherited extends InheritedWidget {
  const _GlassBudgetInherited({required this.registry, required super.child});

  final GlassBudgetRegistry registry;

  @override
  bool updateShouldNotify(_GlassBudgetInherited oldWidget) => oldWidget.registry != registry;
}

/// Marker published by [GlassSharedBackdrop]: descendants share one backdrop
/// capture and do not register individually.
class GlassSharedBackdropMarker extends InheritedWidget {
  const GlassSharedBackdropMarker({super.key, required super.child});

  static bool isInside(BuildContext context) =>
      context.getInheritedWidgetOfExactType<GlassSharedBackdropMarker>() != null;

  @override
  bool updateShouldNotify(GlassSharedBackdropMarker oldWidget) => false;
}

/// Groups several glass capsules (e.g. a top bar row) into a single backdrop
/// sample using Flutter's [BackdropGroup]. The whole group counts as ONE live
/// blur surface against the screen budget.
class GlassSharedBackdrop extends StatefulWidget {
  const GlassSharedBackdrop({
    super.key,
    required this.child,
    this.debugLabel = 'shared-backdrop',
    this.registry,
    this.enabled = true,
  });

  final Widget child;
  final String debugLabel;

  /// Explicit registry (used by overlays that live outside the screen tree).
  final GlassBudgetRegistry? registry;

  /// When false (e.g. solidAccessible quality), no budget slot is consumed.
  final bool enabled;

  @override
  State<GlassSharedBackdrop> createState() => _GlassSharedBackdropState();
}

class _GlassSharedBackdropState extends State<GlassSharedBackdrop> {
  final Object _token = Object();
  final BackdropKey _backdropKey = BackdropKey();
  GlassBudgetRegistry? _registered;

  @override
  void didChangeDependencies() {
    super.didChangeDependencies();
    _sync();
  }

  @override
  void didUpdateWidget(GlassSharedBackdrop oldWidget) {
    super.didUpdateWidget(oldWidget);
    _sync();
  }

  void _sync() {
    final nested = GlassSharedBackdropMarker.isInside(context);
    final target = (!widget.enabled || nested) ? null : (widget.registry ?? GlassBudgetScope.maybeOf(context));
    if (!identical(target, _registered)) {
      _registered?.unregister(_token);
      _registered = target;
    }
    target?.register(_token, label: widget.debugLabel);
  }

  // See LiquidGlassSurface: release the slot on deactivate so a subtree
  // swapped in during the same frame is not double-counted.
  @override
  void deactivate() {
    _registered?.unregister(_token);
    _registered = null;
    super.deactivate();
  }

  @override
  void activate() {
    super.activate();
    _sync();
  }

  @override
  void dispose() {
    _registered?.unregister(_token);
    super.dispose();
  }

  @override
  Widget build(BuildContext context) {
    if (GlassSharedBackdropMarker.isInside(context)) return widget.child;
    return BackdropGroup(backdropKey: _backdropKey, child: GlassSharedBackdropMarker(child: widget.child));
  }
}
