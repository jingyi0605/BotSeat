import 'dart:async';
import 'dart:math' as math;

import 'package:botseat_mobile/design_system/design_system.dart';
import 'package:botseat_mobile/features/settings/shell_kit.dart';
import 'package:botseat_mobile/l10n/app_strings.dart';
import 'package:botseat_mobile/router/app_routes.dart';
import 'package:botseat_mobile/state/app_state.dart';
import 'package:flutter/services.dart' show TextInputAction;
import 'package:flutter/widgets.dart';

/// Parsed enterprise invite deep link
/// `botseat://app/v1/enterprise/join?hub=<url>&invite=<code>`.
@immutable
class EnterpriseInvite {
  const EnterpriseInvite({required this.hubUrl, required this.inviteCode});

  final String hubUrl;
  final String inviteCode;

  static EnterpriseInvite? tryParse(String? link) {
    if (link == null || link.isEmpty) return null;
    final uri = Uri.tryParse(link);
    if (uri == null || uri.scheme != 'botseat' || uri.host != 'app') return null;
    if (uri.path != '/v1/enterprise/join') return null;
    final hub = uri.queryParameters['hub'];
    final invite = uri.queryParameters['invite'];
    if (hub == null || hub.isEmpty || invite == null || invite.isEmpty) return null;
    return EnterpriseInvite(hubUrl: hub, inviteCode: invite);
  }
}

/// Parsed components of a server URL for the 3-part address input.
@immutable
class ServerAddressParts {
  const ServerAddressParts({required this.scheme, required this.host, required this.port});

  final String scheme;
  final String host;
  final String port;

  static String defaultPortFor(String scheme) => scheme == 'http' ? '80' : '443';

  /// Parses an existing URL (e.g. from an invite link or pasted text) into
  /// `(scheme, host, port)`, falling back to `https` + `443`.
  static ServerAddressParts parse(String raw, {String fallbackScheme = 'https'}) {
    final trimmed = raw.trim();
    if (trimmed.isEmpty) {
      return ServerAddressParts(scheme: fallbackScheme, host: '', port: defaultPortFor(fallbackScheme));
    }
    final hasScheme = trimmed.contains('://');
    final candidate = hasScheme ? trimmed : '$fallbackScheme://$trimmed';
    final uri = Uri.tryParse(candidate);
    if (uri != null && (uri.scheme == 'http' || uri.scheme == 'https') && uri.host.isNotEmpty) {
      final scheme = uri.scheme;
      final port = uri.hasPort ? '${uri.port}' : defaultPortFor(scheme);
      return ServerAddressParts(scheme: scheme, host: uri.host, port: port);
    }
    return ServerAddressParts(scheme: fallbackScheme, host: trimmed, port: defaultPortFor(fallbackScheme));
  }

  /// Composes a canonical server URL (`scheme://host` for default 80/443,
  /// otherwise `scheme://host:port`), or returns a validation error code.
  static ({String? url, String? error}) compose({
    required String scheme,
    required String rawHost,
    required String rawPort,
  }) {
    var effectiveScheme = scheme == 'http' ? 'http' : 'https';
    var host = rawHost.trim();
    var portText = rawPort.trim();

    if (host.isEmpty || RegExp(r'\s').hasMatch(host)) {
      return (url: null, error: 'invalid_url');
    }

    if (host.contains('://')) {
      final uri = Uri.tryParse(host);
      if (uri == null || !(uri.scheme == 'http' || uri.scheme == 'https') || uri.host.isEmpty) {
        return (url: null, error: 'invalid_url');
      }
      effectiveScheme = uri.scheme;
      host = uri.host;
      if (uri.hasPort && (portText.isEmpty || portText == '80' || portText == '443')) {
        portText = '${uri.port}';
      } else if (!uri.hasPort && (portText == '80' || portText == '443')) {
        portText = defaultPortFor(effectiveScheme);
      }
    } else {
      host = host.replaceFirst(RegExp(r'/+$'), '');
      final hostPort = RegExp(r'^([^:/\s]+):(\d+)$').firstMatch(host);
      if (hostPort != null) {
        host = hostPort.group(1)!;
        if (portText.isEmpty || portText == '80' || portText == '443') {
          portText = hostPort.group(2)!;
        }
      }
    }

    if (host.isEmpty || host.contains('/')) {
      return (url: null, error: 'invalid_url');
    }

    final defaultPort = int.parse(defaultPortFor(effectiveScheme));
    final int port;
    if (portText.isEmpty) {
      port = defaultPort;
    } else {
      final parsedPort = int.tryParse(portText);
      if (parsedPort == null || parsedPort < 1 || parsedPort > 65535) {
        return (url: null, error: 'invalid_port');
      }
      port = parsedPort;
    }

    final formattedHost = host.contains(':') && !host.startsWith('[') ? '[$host]' : host;
    final composed =
        port == defaultPort ? '$effectiveScheme://$formattedHost' : '$effectiveScheme://$formattedHost:$port';
    final validated = Uri.tryParse(composed);
    if (validated == null || validated.host.isEmpty) {
      return (url: null, error: 'invalid_url');
    }
    return (url: composed, error: null);
  }
}

/// Result of probing a server address.
@immutable
class ServerProbeResult {
  const ServerProbeResult({
    required this.ok,
    this.serverVersion,
    this.enterpriseName,
    this.branding,
    this.error,
  });

  final bool ok;
  final String? serverVersion;
  final String? enterpriseName;
  final EnterpriseBrandingProfile? branding;
  final String? error;
}

/// Result of a credentials sign-in.
@immutable
class SignInResult {
  const SignInResult({this.user, this.error, this.needsAiSetup = false});

  final AppUser? user;
  final String? error;

  /// Spec 015: personal server has no usable model yet.
  final bool needsAiSetup;
}

/// Backend seam for onboarding. Step 5 supplies an FFI implementation; the
/// default [PreviewSignInDelegate] works offline against seed data.
abstract class SignInDelegate {
  Future<ServerProbeResult> probe(String url, {required bool enterprise});
  Future<SignInResult> signIn({
    required String url,
    required String username,
    required String password,
    required bool enterprise,
    String? inviteCode,
  });

  /// Spec 015 first-time AI provider connectivity test.
  Future<bool> testAiProvider({required String provider, required String apiKey});

  ConnectionMode get connectionMode;
}

class PreviewSignInDelegate implements SignInDelegate {
  const PreviewSignInDelegate({this.latency = const Duration(milliseconds: 250), this.needsAiSetup = true});

  final Duration latency;
  final bool needsAiSetup;

  @override
  ConnectionMode get connectionMode => ConnectionMode.preview;

  @override
  Future<ServerProbeResult> probe(String url, {required bool enterprise}) async {
    await Future<void>.delayed(latency);
    final uri = Uri.tryParse(url);
    if (uri == null || !(uri.scheme == 'https' || uri.scheme == 'http') || uri.host.isEmpty) {
      return const ServerProbeResult(ok: false, error: 'invalid_url');
    }
    if (uri.host.contains('unreachable')) return const ServerProbeResult(ok: false, error: 'unreachable');
    return ServerProbeResult(
      ok: true,
      serverVersion: '0.9.2',
      enterpriseName: enterprise ? (uri.host.split('.').length > 1 ? uri.host.split('.')[1] : uri.host) : null,
    );
  }

  @override
  Future<SignInResult> signIn({
    required String url,
    required String username,
    required String password,
    required bool enterprise,
    String? inviteCode,
  }) async {
    await Future<void>.delayed(latency);
    if (username.trim().isEmpty || password.isEmpty) return const SignInResult(error: 'missing_credentials');
    if (password == 'wrong') return const SignInResult(error: 'invalid_credentials');
    final name = username.trim();
    return SignInResult(
      user: AppUser(id: 'user-$name', displayName: name[0].toUpperCase() + name.substring(1), username: name),
      needsAiSetup: !enterprise && needsAiSetup,
    );
  }

  @override
  Future<bool> testAiProvider({required String provider, required String apiKey}) async {
    await Future<void>.delayed(latency * 2);
    return apiKey.trim().length >= 8;
  }
}

enum SignInStep { welcome, server, credentials, aiSetup }

/// Onboarding (`/login`): Welcome → server address probe (+ "连接到企业",
/// enterprise invite deep link) → credentials → Spec 015 first-time AI setup.
///
/// Visual language follows the desktop entry sheet (`SignInFlow.tsx`,
/// `styles/entry.css`): ambient brand glow, isometric seat-matrix hero,
/// frosted entry panel, recessed field wells, luminous primary pill and a
/// numbered stepper. Only the floating top bar uses live blur (1 of 3 budget
/// slots); every in-content surface is static.
class SignInScreen extends StatefulWidget {
  const SignInScreen({
    super.key,
    this.inviteLink,
    this.initialEnterpriseHubUrl,
    this.initialEnterpriseInviteCode,
    this.delegate = const PreviewSignInDelegate(),
    this.initialStep,
  });

  /// `botseat://app/v1/enterprise/join?hub=...&invite=...`.
  final String? inviteLink;

  /// Pre-validated Hub URL from [DeepLinkResolution] (prefill-only, never auto-submits).
  final String? initialEnterpriseHubUrl;

  /// Pre-validated invite code from [DeepLinkResolution] (prefill-only, never auto-submits).
  final String? initialEnterpriseInviteCode;
  final SignInDelegate delegate;
  final SignInStep? initialStep;

  @override
  State<SignInScreen> createState() => _SignInScreenState();
}

enum _AiTest { idle, testing, ok, failed }

class _SignInScreenState extends State<SignInScreen> {
  late final EnterpriseInvite? _invite = _resolveInitialInvite();
  late SignInStep _step = widget.initialStep ?? (_invite != null ? SignInStep.server : SignInStep.welcome);
  late final ServerAddressParts _initialAddress = ServerAddressParts.parse(_invite?.hubUrl ?? '');
  late String _scheme = _initialAddress.scheme;
  late final TextEditingController _host = TextEditingController(text: _initialAddress.host);
  late final TextEditingController _port = TextEditingController(text: _initialAddress.port);
  final TextEditingController _username = TextEditingController();
  final TextEditingController _password = TextEditingController();
  final TextEditingController _apiKey = TextEditingController();
  final FocusNode _portFocus = FocusNode();
  final FocusNode _passwordFocus = FocusNode();
  final ScrollController _scroll = ScrollController();
  late final bool _enterprise = _invite != null;

  EnterpriseInvite? _resolveInitialInvite() {
    final fromLink = EnterpriseInvite.tryParse(widget.inviteLink);
    if (fromLink != null) return fromLink;
    final hub = widget.initialEnterpriseHubUrl?.trim() ?? '';
    final code = widget.initialEnterpriseInviteCode?.trim() ?? '';
    if (hub.isEmpty && code.isEmpty) return null;
    return EnterpriseInvite(hubUrl: hub, inviteCode: code);
  }

  bool _busy = false;
  String? _error;
  ServerProbeResult? _probe;
  String _aiProvider = 'Anthropic';
  _AiTest _aiTest = _AiTest.idle;
  int _aiAttempt = 0;
  bool _forward = true;
  bool _showPassword = false;
  bool _showApiKey = false;

  @override
  void dispose() {
    _host.dispose();
    _port.dispose();
    _username.dispose();
    _password.dispose();
    _apiKey.dispose();
    _portFocus.dispose();
    _passwordFocus.dispose();
    _scroll.dispose();
    super.dispose();
  }

  void _selectScheme(String nextScheme) {
    final normalized = nextScheme == 'http' ? 'http' : 'https';
    if (_scheme == normalized) return;
    setState(() {
      _scheme = normalized;
      final currentPort = _port.text.trim();
      if (currentPort.isEmpty || currentPort == '80' || currentPort == '443') {
        final nextPort = ServerAddressParts.defaultPortFor(normalized);
        _port.value = TextEditingValue(
          text: nextPort,
          selection: TextSelection.collapsed(offset: nextPort.length),
        );
      }
      _error = null;
    });
  }

  void _onHostChanged(String raw) {
    final trimmed = raw.trim();
    if (!trimmed.contains('://')) return;
    final parsed = ServerAddressParts.parse(trimmed, fallbackScheme: _scheme);
    if (parsed.host.isEmpty || parsed.host == trimmed) return;
    setState(() {
      _scheme = parsed.scheme;
      _host.value = TextEditingValue(
        text: parsed.host,
        selection: TextSelection.collapsed(offset: parsed.host.length),
      );
      _port.value = TextEditingValue(
        text: parsed.port,
        selection: TextSelection.collapsed(offset: parsed.port.length),
      );
    });
  }

  void _onPortChanged(String raw) {
    final digits = raw.replaceAll(RegExp(r'[^0-9]'), '');
    final clamped = digits.length > 5 ? digits.substring(0, 5) : digits;
    if (clamped != raw) {
      _port.value = TextEditingValue(
        text: clamped,
        selection: TextSelection.collapsed(offset: clamped.length),
      );
    }
  }

  ({String? url, String? error}) _composeServerUrl() =>
      ServerAddressParts.compose(scheme: _scheme, rawHost: _host.text, rawPort: _port.text);

  String _errorText(S s, String code) => switch (code) {
        'invalid_url' => s.tr('请输入有效的 IP 地址或域名', 'Enter a valid IP address or domain'),
        'invalid_port' => s.tr('请输入 1–65535 之间的有效端口号', 'Enter a valid port between 1 and 65535'),
        'unreachable' => s.tr('无法连接到服务器，请检查地址或网络', 'Cannot reach the server; check the address or network'),
        'missing_credentials' => s.tr('请输入用户名和密码', 'Enter your username and password'),
        'invalid_credentials' => s.tr('用户名或密码不正确', 'Incorrect username or password'),
        _ => code,
      };

  /// Switches step (call inside `setState`) and remembers the slide direction.
  void _go(SignInStep next, {bool forward = true}) {
    _forward = forward;
    _step = next;
    if (_scroll.hasClients) _scroll.jumpTo(0);
  }

  Future<void> _probeServer() async {
    final s = S.of(context);
    final composed = _composeServerUrl();
    if (composed.url == null) {
      setState(() {
        _busy = false;
        _error = _errorText(s, composed.error ?? 'invalid_url');
      });
      return;
    }
    setState(() {
      _busy = true;
      _error = null;
    });
    final result = await widget.delegate.probe(composed.url!, enterprise: _enterprise);
    if (!mounted) return;
    setState(() {
      _busy = false;
      _probe = result;
      if (result.ok) {
        _go(SignInStep.credentials);
      } else {
        _error = _errorText(s, result.error ?? 'unreachable');
      }
    });
  }

  Future<void> _signIn() async {
    final s = S.of(context);
    setState(() {
      _busy = true;
      _error = null;
    });
    final url = _composeServerUrl().url ?? '';
    final result = await widget.delegate.signIn(
      url: url,
      username: _username.text,
      password: _password.text,
      enterprise: _enterprise,
      inviteCode: (_invite?.inviteCode.isNotEmpty ?? false) ? _invite!.inviteCode : null,
    );
    if (!mounted) return;
    if (result.user == null) {
      setState(() {
        _busy = false;
        _error = _errorText(s, result.error ?? 'invalid_credentials');
      });
      return;
    }
    final controller = AppScope.read(context);
    final host = displayHost(url);
    final enterpriseName = _probe?.enterpriseName ?? host;
    // Live sign-in already synced the real saved spaces (partition keys) and
    // activated the signed-in one; only the offline preview needs a placeholder.
    if (widget.delegate.connectionMode != ConnectionMode.liveBackend) {
      controller.addSpace(
        SavedSpace(
          id: _enterprise ? 'space-ent-$host' : 'space-personal-$host',
          kind: _enterprise ? SpaceKind.enterprise : SpaceKind.personal,
          name: _enterprise ? LocalizedText.same(enterpriseName) : const LocalizedText('个人空间', 'Personal'),
          serverUrl: url,
          enterpriseName: _enterprise ? enterpriseName : null,
        ),
      );
    }
    controller.signIn(user: result.user!, serverUrl: url, mode: widget.delegate.connectionMode);
    if (_enterprise && _probe?.branding?.enabled == true) {
      controller.applyEnterpriseBranding(_probe!.branding, serverUrl: url);
    } else if (!_enterprise) {
      controller.clearEnterpriseBranding();
    }
    setState(() => _busy = false);
    if (result.needsAiSetup && !_enterprise) {
      setState(() => _go(SignInStep.aiSetup));
    } else {
      _finish();
    }
  }

  Future<void> _testAi() async {
    final attempt = ++_aiAttempt;
    setState(() => _aiTest = _AiTest.testing);
    final ok = await widget.delegate.testAiProvider(provider: _aiProvider, apiKey: _apiKey.text);
    if (!mounted || attempt != _aiAttempt) return;
    setState(() => _aiTest = ok ? _AiTest.ok : _AiTest.failed);
  }

  void _cancelAiTest() {
    _aiAttempt++;
    setState(() => _aiTest = _AiTest.idle);
  }

  void _finish() {
    Navigator.of(context).pushNamedAndRemoveUntil(AppRoutes.directory, (_) => false);
  }

  void _back() {
    setState(() {
      _error = null;
      switch (_step) {
        case SignInStep.welcome:
          break;
        case SignInStep.server:
          _go(SignInStep.welcome, forward: false);
        case SignInStep.credentials:
          _go(SignInStep.server, forward: false);
        case SignInStep.aiSetup:
          _go(SignInStep.credentials, forward: false);
      }
    });
  }

  @override
  Widget build(BuildContext context) {
    final s = S.of(context);
    final reduce = GlassQualityScope.reduceMotionOf(context);
    final stepKey = ValueKey<String>('sign-in-${_step.name}');
    final Widget body = KeyedSubtree(
      key: stepKey,
      child: switch (_step) {
        SignInStep.welcome => _welcome(context),
        SignInStep.server => _serverStep(context),
        SignInStep.credentials => _credentialsStep(context),
        SignInStep.aiSetup => _aiSetupStep(context),
      },
    );
    final dx = _forward ? 0.07 : -0.07;
    final welcome = _step == SignInStep.welcome;
    final activeEntryBranding =
        _step == SignInStep.credentials && _enterprise && (_probe?.branding?.enabled ?? false)
            ? _probe!.branding
            : null;
    final entryServerUrl = _composeServerUrl().url ?? _host.text.trim();
    final isDark = BotSeatTheme.of(context).isDark;
    final entryBgUrl = activeEntryBranding?.resolveAssetUrl(
      entryServerUrl,
      isDark ? 'loginBackgroundDark' : 'loginBackgroundLight',
      fallbackSlot: isDark ? 'loginBackgroundLight' : 'loginBackgroundDark',
    );
    final entryIconUrl = activeEntryBranding?.resolveAssetUrl(
      entryServerUrl,
      isDark ? 'appIconDark' : 'appIconLight',
      fallbackSlot: isDark ? 'appIconLight' : 'appIconDark',
    );
    final entryTitleName = (activeEntryBranding != null && activeEntryBranding.brandName.isNotEmpty)
        ? activeEntryBranding.brandName
        : 'BotSeat';

    final scaffold = _EntryScaffold(
      scrollController: _scroll,
      hero: welcome,
      hasCustomBackdrop: entryBgUrl != null,
      leading: _step == SignInStep.server || _step == SignInStep.credentials ? ShellBackButton(onPressed: _back) : null,
      title: welcome
          ? null
          : GlassTitlePill(
              leading: entryIconUrl != null
                  ? ClipRRect(
                      borderRadius: BorderRadius.circular(7),
                      child: Image.network(
                        entryIconUrl,
                        width: 26,
                        height: 26,
                        fit: BoxFit.cover,
                        errorBuilder: (_, __, ___) => const BotAvatar(
                          spec: BotAvatarSpec(BotAvatarColor.cyan, BotAvatarShape.visor),
                          size: 26,
                        ),
                      ),
                    )
                  : const BotAvatar(spec: BotAvatarSpec(BotAvatarColor.cyan, BotAvatarShape.visor), size: 26),
              title: _step == SignInStep.aiSetup
                  ? s.tr('初始设置', 'First-time setup')
                  : s.tr('登录 $entryTitleName', 'Sign in to $entryTitleName'),
            ),
      child: AnimatedSwitcher(
        duration: reduce ? Duration.zero : const Duration(milliseconds: 380),
        reverseDuration: reduce ? Duration.zero : const Duration(milliseconds: 220),
        switchInCurve: Curves.easeOutCubic,
        switchOutCurve: Curves.easeInCubic,
        layoutBuilder: (current, previous) => Stack(
          fit: StackFit.passthrough,
          alignment: Alignment.topCenter,
          children: <Widget>[...previous, if (current != null) current],
        ),
        transitionBuilder: (child, animation) {
          final incoming = child.key == stepKey;
          return FadeTransition(
            opacity: animation,
            child: SlideTransition(
              position: Tween<Offset>(begin: Offset(incoming ? dx : -dx, 0), end: Offset.zero).animate(animation),
              child: child,
            ),
          );
        },
        child: body,
      ),
    );

    if (entryBgUrl == null) {
      return scaffold;
    }
    final overlayOpacity = activeEntryBranding!.loginBackgroundOverlayOpacity.clamp(0.0, 0.85);
    return Stack(
      fit: StackFit.expand,
      children: <Widget>[
        Positioned.fill(
          key: const ValueKey<String>('mobile-entry-custom-bg'),
          child: Image.network(
            entryBgUrl,
            fit: activeEntryBranding.loginBackgroundFit == 'contain' ? BoxFit.contain : BoxFit.cover,
            errorBuilder: (_, __, ___) => const SizedBox.shrink(),
          ),
        ),
        Positioned.fill(
          child: ColoredBox(
            color: (isDark ? const Color(0xFF080C16) : const Color(0xFFF8FAFC)).withValues(alpha: overlayOpacity),
          ),
        ),
        scaffold,
      ],
    );
  }

  List<String> _stepLabels(S s) => <String>[
        _enterprise ? s.tr('企业 Hub', 'Hub') : s.tr('服务器', 'Server'),
        s.tr('账号', 'Account'),
      ];

  // ---------------------------------------------------------------------------
  // Welcome
  // ---------------------------------------------------------------------------

  Widget _welcome(BuildContext context) {
    final s = S.of(context);
    final theme = BotSeatTheme.of(context);
    final p = theme.palette;
    final t = theme.typography;
    return _StepLayout(
      centerTop: true,
      top: <Widget>[
        const _Rise(child: Center(child: _SeatMatrix())),
        const SizedBox(height: 14),
        _Rise(
          delay: const Duration(milliseconds: 80),
          child: Text(
            'BotSeat',
            textAlign: TextAlign.center,
            style: t.largeTitle.copyWith(
              fontSize: 40,
              height: 1.1,
              letterSpacing: -1.3,
              fontWeight: uiWeight(FontWeight.w700),
            ),
          ),
        ),
        const SizedBox(height: 8),
        _Rise(
          delay: const Duration(milliseconds: 140),
          child: Column(
            children: <Widget>[
              Text(
                s.tr('专业的智能机器人矩阵', 'A professional AI bot matrix'),
                textAlign: TextAlign.center,
                style: t.body.copyWith(
                  fontSize: 17,
                  fontWeight: uiWeight(FontWeight.w600),
                  letterSpacing: -0.2,
                  color: p.text,
                ),
              ),
              const SizedBox(height: 6),
              Padding(
                padding: const EdgeInsets.symmetric(horizontal: 18),
                child: Text(
                  s.tr(
                    '你的机器人同事：会调研、写代码、管日程，随时在手机上协作。',
                    'Your bot coworkers research, code and plan — collaborate from your phone.',
                  ),
                  textAlign: TextAlign.center,
                  style: t.body.copyWith(fontSize: 14.5, height: 1.5, color: p.text2),
                ),
              ),
            ],
          ),
        ),
        const SizedBox(height: 18),
        _Rise(
          delay: const Duration(milliseconds: 200),
          child: Wrap(
            alignment: WrapAlignment.center,
            spacing: 8,
            runSpacing: 8,
            children: <Widget>[
              _HeroChip(icon: BotSeatIcons.shield, label: s.tr('本地优先', 'Local-first')),
              _HeroChip(icon: _EntryIcons.groups, label: s.tr('多机器人协作', 'Multi-bot teamwork')),
              _HeroChip(icon: _EntryIcons.desktop, label: s.tr('专属虚拟电脑', 'Own virtual computer')),
            ],
          ),
        ),
      ],
      bottom: <Widget>[
        const SizedBox(height: 28),
        _Rise(
          delay: const Duration(milliseconds: 260),
          child: _EntryButton(
            key: const ValueKey<String>('sign-in-start'),
            label: s.tr('开始使用', 'Get started'),
            trailingIcon: _EntryIcons.arrowForward,
            onPressed: () => setState(() => _go(SignInStep.server)),
          ),
        ),
      ],
    );
  }

  // ---------------------------------------------------------------------------
  // Server
  // ---------------------------------------------------------------------------

  Widget _serverStep(BuildContext context) {
    final s = S.of(context);
    final invite = _invite;
    return _StepLayout(
      top: <Widget>[
        _EntryStepper(labels: _stepLabels(s), index: 0),
        const SizedBox(height: 22),
        _EntryHeading(
          title: s.tr('连接服务器', 'Connect a server'),
          subtitle: s.tr('输入你的 BotSeat 服务器地址。', 'Enter your BotSeat server address.'),
        ),
        const SizedBox(height: 20),
        if (invite != null) ...<Widget>[
          _InviteBanner(
            key: const ValueKey<String>('sign-in-invite-banner'),
            title: s.tr('你收到了企业邀请', 'You have an enterprise invite'),
            message: invite.hubUrl.isNotEmpty
                ? s.tr(
                    '将连接到 ${displayHost(invite.hubUrl)}，登录后自动加入企业。',
                    'Connecting to ${displayHost(invite.hubUrl)}; you join automatically after sign-in.',
                  )
                : s.tr('请输入企业 Hub 地址，登录后加入企业。', 'Enter your enterprise Hub address to sign in and join.'),
            code: invite.inviteCode.isNotEmpty
                ? s.tr('邀请码 ${invite.inviteCode}', 'Code ${invite.inviteCode}')
                : s.tr('企业空间', 'Enterprise space'),
          ),
          const SizedBox(height: 12),
        ],
        _EntryPanel(
          children: <Widget>[
            _FieldLabel(s.tr('协议', 'Protocol')),
            _ProtocolSelector(scheme: _scheme, onChanged: _selectScheme),
            const SizedBox(height: 14),
            Row(
              crossAxisAlignment: CrossAxisAlignment.start,
              children: <Widget>[
                Expanded(
                  child: _EntryField(
                    controller: _host,
                    label: s.tr('IP 地址或域名', 'IP or domain'),
                    placeholder: 'botseat.example.com',
                    icon: _enterprise ? _EntryIcons.domain : BotSeatIcons.globe,
                    keyboardType: TextInputType.url,
                    textInputAction: TextInputAction.next,
                    invalid: _error != null,
                    fieldKey: const ValueKey<String>('sign-in-server-field'),
                    onChanged: _onHostChanged,
                    onSubmitted: (_) => _portFocus.requestFocus(),
                  ),
                ),
                const SizedBox(width: 10),
                SizedBox(
                  width: 96,
                  child: _EntryField(
                    controller: _port,
                    focusNode: _portFocus,
                    label: s.tr('端口', 'Port'),
                    placeholder: ServerAddressParts.defaultPortFor(_scheme),
                    keyboardType: TextInputType.number,
                    textInputAction: TextInputAction.go,
                    mono: true,
                    invalid: _error != null,
                    fieldKey: const ValueKey<String>('sign-in-port-field'),
                    onChanged: _onPortChanged,
                    onSubmitted: (_) {
                      if (!_busy) _probeServer();
                    },
                  ),
                ),
              ],
            ),
            if (_error != null)
              ShellNotice(
                key: const ValueKey<String>('sign-in-error'),
                tone: NoticeTone.danger,
                icon: _EntryIcons.error,
                message: _error!,
                margin: const EdgeInsets.only(top: 12),
              ),
          ],
        ),
      ],
      bottom: <Widget>[
        const SizedBox(height: 22),
        _EntryButton(
          key: const ValueKey<String>('sign-in-probe'),
          label: _busy ? s.tr('正在检测…', 'Checking…') : s.tr('下一步', 'Next'),
          busy: _busy,
          trailingIcon: _EntryIcons.arrowForward,
          onPressed: _busy ? null : _probeServer,
        ),
      ],
    );
  }

  // ---------------------------------------------------------------------------
  // Credentials
  // ---------------------------------------------------------------------------

  Widget _credentialsStep(BuildContext context) {
    final s = S.of(context);
    final composedUrl = _composeServerUrl().url ?? _host.text.trim();
    final host = displayHost(composedUrl);
    final version = _probe?.serverVersion;
    final invite = _invite;
    final branding = _enterprise && (_probe?.branding?.enabled ?? false) ? _probe!.branding : null;
    return _StepLayout(
      top: <Widget>[
        _EntryStepper(labels: _stepLabels(s), index: 1),
        const SizedBox(height: 22),
        _EntryHeading(
          title: (branding != null && branding.loginTitle.isNotEmpty)
              ? branding.loginTitle
              : s.tr('登录账号', 'Sign in'),
          subtitle: (branding != null && branding.loginSubtitle.isNotEmpty)
              ? branding.loginSubtitle
              : (branding != null && branding.slogan.isNotEmpty)
                  ? branding.slogan
                  : s.tr(
                      '使用该${_enterprise ? '企业' : '服务器'}的账号登录。',
                      'Sign in with your account on this ${_enterprise ? 'enterprise' : 'server'}.',
                    ),
        ),
        const SizedBox(height: 20),
        _EntryPanel(
          children: <Widget>[
            _ServerContext(
              enterprise: _enterprise,
              spaceLabel: _enterprise ? s.tr('企业空间', 'Enterprise') : s.tr('个人空间', 'Personal'),
              enterpriseName: _probe?.enterpriseName,
              detail: version == null ? host : '$host · $version',
              changeLabel: s.tr('更换', 'Change'),
              onChange: _busy ? null : _back,
            ),
            const SizedBox(height: 16),
            _EntryField(
              controller: _username,
              label: s.tr('用户名', 'Username'),
              placeholder: s.tr('用户名或邮箱', 'Username or email'),
              icon: BotSeatIcons.person,
              textInputAction: TextInputAction.next,
              fieldKey: const ValueKey<String>('sign-in-username'),
              onSubmitted: (_) => _passwordFocus.requestFocus(),
            ),
            const SizedBox(height: 14),
            _EntryField(
              controller: _password,
              focusNode: _passwordFocus,
              label: s.tr('密码', 'Password'),
              placeholder: '••••••••',
              icon: BotSeatIcons.lock,
              obscureText: !_showPassword,
              textInputAction: TextInputAction.go,
              invalid: _error != null,
              fieldKey: const ValueKey<String>('sign-in-password'),
              onSubmitted: (_) {
                if (!_busy) _signIn();
              },
              trailing: _FieldIconButton(
                key: const ValueKey<String>('sign-in-password-visibility'),
                icon: _showPassword ? _EntryIcons.eyeOff : _EntryIcons.eye,
                semanticLabel: _showPassword ? s.tr('隐藏密码', 'Hide password') : s.tr('显示密码', 'Show password'),
                onTap: () => setState(() => _showPassword = !_showPassword),
              ),
            ),
            if (invite != null && invite.inviteCode.isNotEmpty && _enterprise) ...<Widget>[
              const SizedBox(height: 12),
              _RouteHint(
                enterprise: true,
                text: s.tr(
                  '登录后自动加入企业（邀请码 ${invite.inviteCode}）',
                  'You join automatically after sign-in (code ${invite.inviteCode})',
                ),
              ),
            ],
            if (_error != null)
              ShellNotice(
                key: const ValueKey<String>('sign-in-error'),
                tone: NoticeTone.danger,
                icon: _EntryIcons.error,
                message: _error!,
                margin: const EdgeInsets.only(top: 12),
              ),
            if (branding != null && branding.loginNotice.isNotEmpty)
              Padding(
                padding: const EdgeInsets.only(top: 12),
                child: Text(
                  branding.loginNotice,
                  key: const ValueKey<String>('mobile-entry-login-notice'),
                  style: BotSeatTheme.of(context).typography.caption,
                ),
              ),
            if (branding != null && (branding.supportContact.isNotEmpty || branding.copyrightText.isNotEmpty))
              Padding(
                padding: const EdgeInsets.only(top: 8),
                child: Text(
                  [branding.supportContact, branding.copyrightText].where((v) => v.isNotEmpty).join(' · '),
                  style: BotSeatTheme.of(context).typography.caption.copyWith(
                        color: BotSeatTheme.of(context).palette.faint,
                      ),
                ),
              ),
          ],
        ),
      ],
      bottom: <Widget>[
        const SizedBox(height: 22),
        _EntryButton(
          key: const ValueKey<String>('sign-in-submit'),
          label: _busy ? s.tr('正在登录…', 'Signing in…') : s.tr('登录', 'Sign in'),
          busy: _busy,
          trailingIcon: _EntryIcons.arrowForward,
          onPressed: _busy ? null : _signIn,
        ),
        const SizedBox(height: 12),
        _Footnote(
          _enterprise
              ? s.tr('企业空间只使用 Hub 统一提供的模型，无需自行配置。', 'Enterprise spaces only use Hub-provided models; no setup needed.')
              : s.tr('账号由你的 BotSeat Server 管理员创建。', 'Accounts are created by your BotSeat Server owner.'),
        ),
      ],
    );
  }

  // ---------------------------------------------------------------------------
  // AI setup (Spec 015; personal spaces only)
  // ---------------------------------------------------------------------------

  Widget _aiSetupStep(BuildContext context) {
    final s = S.of(context);
    final testing = _aiTest == _AiTest.testing;
    final ollama = _aiProvider == 'Ollama';
    final providers = <_ProviderInfo>[
      _ProviderInfo('Anthropic', s.tr('Claude 系列模型', 'Claude models'), const Color(0xFFD97757), glyph: 'A'),
      _ProviderInfo('OpenAI', s.tr('GPT 系列模型', 'GPT models'), const Color(0xFF10A37F), glyph: 'O'),
      _ProviderInfo('DeepSeek', s.tr('DeepSeek 系列模型', 'DeepSeek models'), const Color(0xFF4D6BFE), glyph: 'D'),
      _ProviderInfo('Ollama', s.tr('本地私有部署', 'Local, self-hosted'), const Color(0xFF6B6B78), icon: BotSeatIcons.cpu),
    ];
    final Widget status = switch (_aiTest) {
      _AiTest.idle => const SizedBox.shrink(),
      _AiTest.testing => _StatusLine(
          key: const ValueKey<String>('ai-setup-testing'),
          tone: NoticeTone.info,
          busy: true,
          message: s.tr('正在测试 $_aiProvider 连接…', 'Testing $_aiProvider…'),
        ),
      _AiTest.ok => _StatusLine(
          key: const ValueKey<String>('ai-setup-ok'),
          tone: NoticeTone.success,
          icon: BotSeatIcons.checkCircle,
          message: s.tr('连接成功，机器人已可以使用该模型。', 'Connected — your bots can use this model now.'),
        ),
      _AiTest.failed => _StatusLine(
          key: const ValueKey<String>('ai-setup-failed'),
          tone: NoticeTone.danger,
          icon: _EntryIcons.error,
          message: s.tr('连接失败，请检查 API Key 后重试。', 'Connection failed — check the API key and retry.'),
        ),
    };
    Widget tile(_ProviderInfo info) => _ProviderTile(
          key: ValueKey<String>('ai-setup-provider-${info.name}'),
          info: info,
          selected: info.name == _aiProvider,
          onTap: testing ? null : () => setState(() => _aiProvider = info.name),
        );
    return _StepLayout(
      top: <Widget>[
        _EntryHeading(
          title: s.tr('配置第一个 AI 模型', 'Set up your first AI model'),
          subtitle: s.tr(
            '机器人需要至少一个可用模型才能工作。你也可以稍后在“设置 › AI 模型”中配置。',
            'Bots need at least one model. You can also do this later in Settings › AI models.',
          ),
        ),
        const SizedBox(height: 20),
        _EntryPanel(
          children: <Widget>[
            _FieldLabel(s.tr('选择服务商', 'Choose a provider')),
            Row(
              children: <Widget>[
                Expanded(child: tile(providers[0])),
                const SizedBox(width: 10),
                Expanded(child: tile(providers[1])),
              ],
            ),
            const SizedBox(height: 10),
            Row(
              children: <Widget>[
                Expanded(child: tile(providers[2])),
                const SizedBox(width: 10),
                Expanded(child: tile(providers[3])),
              ],
            ),
            const SizedBox(height: 16),
            _EntryField(
              controller: _apiKey,
              label: ollama ? s.tr('本地地址', 'Local URL') : 'API Key',
              placeholder: ollama ? 'http://192.168.1.8:11434' : 'sk-…',
              icon: ollama ? BotSeatIcons.link : BotSeatIcons.key,
              obscureText: !ollama && !_showApiKey,
              keyboardType: ollama ? TextInputType.url : null,
              mono: true,
              invalid: _aiTest == _AiTest.failed,
              fieldKey: const ValueKey<String>('ai-setup-key'),
              trailing: ollama
                  ? null
                  : _FieldIconButton(
                      icon: _showApiKey ? _EntryIcons.eyeOff : _EntryIcons.eye,
                      semanticLabel:
                          _showApiKey ? s.tr('隐藏 API Key', 'Hide API key') : s.tr('显示 API Key', 'Show API key'),
                      onTap: () => setState(() => _showApiKey = !_showApiKey),
                    ),
            ),
            if (_aiTest != _AiTest.idle) ...<Widget>[const SizedBox(height: 12), status],
          ],
        ),
      ],
      bottom: <Widget>[
        const SizedBox(height: 22),
        Row(
          children: <Widget>[
            Expanded(
              child: _EntryButton(
                key: const ValueKey<String>('ai-setup-skip'),
                label: s.tr('跳过', 'Skip'),
                secondary: true,
                haptic: HapticEffect.lightTap,
                onPressed: testing ? null : _finish,
              ),
            ),
            const SizedBox(width: 10),
            Expanded(
              child: switch (_aiTest) {
                _AiTest.testing => _EntryButton(
                    key: const ValueKey<String>('ai-setup-cancel'),
                    label: s.cancel,
                    secondary: true,
                    haptic: HapticEffect.lightTap,
                    onPressed: _cancelAiTest,
                  ),
                _AiTest.ok => _EntryButton(
                    key: const ValueKey<String>('ai-setup-done'),
                    label: s.done,
                    trailingIcon: _EntryIcons.arrowForward,
                    onPressed: _finish,
                  ),
                _AiTest.failed => _EntryButton(
                    key: const ValueKey<String>('ai-setup-retry'),
                    label: s.retry,
                    onPressed: _testAi,
                  ),
                _AiTest.idle => _EntryButton(
                    key: const ValueKey<String>('ai-setup-test'),
                    label: s.tr('测试连接', 'Test connection'),
                    onPressed: _testAi,
                  ),
              },
            ),
          ],
        ),
        const SizedBox(height: 12),
        _Footnote(
          s.tr('仅个人空间需要配置；企业空间由 Hub 统一提供模型。', 'Only personal spaces need this; enterprise spaces use Hub models.'),
        ),
      ],
    );
  }
}

// =============================================================================
// Entry chrome
// =============================================================================

/// Material-font glyphs used only by the entry flow (no material import).
abstract final class _EntryIcons {
  static const String _f = 'MaterialIcons';
  static const IconData arrowForward = IconData(0xf57a, fontFamily: _f, matchTextDirection: true);
  static const IconData eye = IconData(0xf4a1, fontFamily: _f);
  static const IconData eyeOff = BotSeatIcons.eyeOff;
  static const IconData domain = IconData(0xefe3, fontFamily: _f);
  static const IconData dns = IconData(0xefd4, fontFamily: _f);
  static const IconData groups = IconData(0xf0db, fontFamily: _f);
  static const IconData desktop = IconData(0xefb1, fontFamily: _f);
  static const IconData error = IconData(0xf712, fontFamily: _f);
}

/// Brand tones borrowed from the desktop seat matrix (`--avatar-indigo`,
/// `--avatar-teal`) for ambient light and orbs.
const Color _kIndigo = Color(0xFF6E7CFF);
const Color _kTeal = Color(0xFF2DBEB2);
const Color _kAmber = Color(0xFFFFB547);
const Color _kOrchid = Color(0xFFB07CFF);

/// Static (zero-blur) entry surface colors, mirroring the desktop
/// `--entry-tile-*` / `--entry-field-*` tokens.
@immutable
class _EntryColors {
  const _EntryColors({
    required this.panelTop,
    required this.panelBottom,
    required this.panelRim,
    required this.panelShadow,
    required this.tileBg,
    required this.tileBgActive,
    required this.tileRim,
    required this.fieldBg,
    required this.fieldBgFocus,
    required this.fieldRim,
    required this.fieldRimFocus,
    required this.fieldRing,
    required this.chipBg,
  });

  final Color panelTop;
  final Color panelBottom;
  final Color panelRim;
  final List<BoxShadow> panelShadow;
  final Color tileBg;
  final Color tileBgActive;
  final Color tileRim;
  final Color fieldBg;
  final Color fieldBgFocus;
  final Color fieldRim;
  final Color fieldRimFocus;
  final Color fieldRing;
  final Color chipBg;

  static _EntryColors of(BotSeatPalette p) => p.isDark ? _dark : _light;

  static const _EntryColors _light = _EntryColors(
    panelTop: Color(0xE6FFFFFF),
    panelBottom: Color(0xB8FFFFFF),
    panelRim: Color(0xF2FFFFFF),
    panelShadow: <BoxShadow>[
      BoxShadow(color: Color(0x0F111318), spreadRadius: 0.5),
      BoxShadow(color: Color(0x08000000), blurRadius: 3, offset: Offset(0, 1)),
      BoxShadow(color: Color(0x141E2878), blurRadius: 36, offset: Offset(0, 16), spreadRadius: -6),
    ],
    tileBg: Color(0x0A111318),
    tileBgActive: Color(0xFFFFFFFF),
    tileRim: Color(0x14111318),
    fieldBg: Color(0x0A111318),
    fieldBgFocus: Color(0xFFFFFFFF),
    fieldRim: Color(0x17111318),
    fieldRimFocus: Color(0x52111318),
    fieldRing: Color(0x0F111318),
    chipBg: Color(0x99FFFFFF),
  );

  static const _EntryColors _dark = _EntryColors(
    panelTop: Color(0xC72C2C30),
    panelBottom: Color(0xA61E1E22),
    panelRim: Color(0x1AFFFFFF),
    panelShadow: <BoxShadow>[
      BoxShadow(color: Color(0x73000000), blurRadius: 40, offset: Offset(0, 18), spreadRadius: -8),
    ],
    tileBg: Color(0x0BFFFFFF),
    tileBgActive: Color(0x17FFFFFF),
    tileRim: Color(0x14FFFFFF),
    fieldBg: Color(0x33000000),
    fieldBgFocus: Color(0x47000000),
    fieldRim: Color(0x17FFFFFF),
    fieldRimFocus: Color(0x52FFFFFF),
    fieldRing: Color(0x0FFFFFFF),
    chipBg: Color(0x12FFFFFF),
  );
}

/// Page frame: ambient glow canvas, keyboard-aware scroll body and the
/// floating top capsule bar (the only live glass on the page).
class _EntryScaffold extends StatelessWidget {
  const _EntryScaffold({
    required this.scrollController,
    required this.hero,
    required this.child,
    this.hasCustomBackdrop = false,
    this.leading,
    this.title,
  });

  final ScrollController scrollController;
  final bool hero;
  final bool hasCustomBackdrop;
  final Widget? leading;
  final Widget? title;
  final Widget child;

  @override
  Widget build(BuildContext context) {
    final p = BotSeatTheme.of(context).palette;
    final safe = MediaQuery.paddingOf(context);
    final insets = MediaQuery.viewInsetsOf(context);
    final showBar = leading != null || title != null;
    final top = showBar ? BotSeatMetrics.contentTop(safe) + 6 : safe.top + 28;
    final bottom = math.max(safe.bottom, insets.bottom) + 16;
    return GlassBudgetScope(
      child: ColoredBox(
        color: hasCustomBackdrop ? const Color(0x00000000) : p.settingsBackground,
        child: Stack(
          children: <Widget>[
            if (!hasCustomBackdrop) Positioned.fill(child: _AmbientBackdrop(hero: hero)),
            Positioned.fill(
              child: ScrollEdgeFeather.underBars(
                context,
                hasBottomBar: false,
                child: LayoutBuilder(
                  builder: (context, constraints) {
                    final isTablet = ResponsiveScope.of(context).isTablet;
                    return SingleChildScrollView(
                      controller: scrollController,
                      padding: EdgeInsets.fromLTRB(20, top, 20, bottom),
                      child: Center(
                        child: ConstrainedBox(
                          constraints: BoxConstraints(
                            minHeight: math.max(0, constraints.maxHeight - top - bottom),
                            maxWidth: isTablet ? 500 : double.infinity,
                          ),
                          child: child,
                        ),
                      ),
                    );
                  },
                ),
              ),
            ),
            if (showBar)
              Positioned(
                top: 0,
                left: 0,
                right: 0,
                child: FloatingTopCapsuleBar(
                  leading: leading,
                  centerTitle: true,
                  scrollController: scrollController,
                  title: title,
                ),
              ),
          ],
        ),
      ),
    );
  }
}

/// Soft brand light behind the entry flow (desktop `EntryChrome` ambience).
/// Static radial gradients only; glides between hero and form layouts.
class _AmbientBackdrop extends StatelessWidget {
  const _AmbientBackdrop({required this.hero});

  final bool hero;

  @override
  Widget build(BuildContext context) {
    final p = BotSeatTheme.of(context).palette;
    final dark = p.isDark;
    final reduce = GlassQualityScope.reduceMotionOf(context);
    final duration = reduce ? Duration.zero : const Duration(milliseconds: 700);
    return IgnorePointer(
      child: LayoutBuilder(
        builder: (context, c) {
          final w = c.maxWidth;
          final h = c.maxHeight;
          Widget glow({required double left, required double top, required double size, required Color color}) {
            return AnimatedPositioned(
              duration: duration,
              curve: Curves.easeInOutCubic,
              left: left,
              top: top,
              width: size,
              height: size,
              child: DecoratedBox(
                decoration: BoxDecoration(
                  shape: BoxShape.circle,
                  gradient: RadialGradient(
                    colors: <Color>[
                      color,
                      color.withValues(alpha: color.a * 0.4),
                      color.withValues(alpha: 0),
                    ],
                    stops: const <double>[0, 0.45, 1],
                  ),
                ),
              ),
            );
          }

          return Stack(
            clipBehavior: Clip.hardEdge,
            children: <Widget>[
              glow(
                left: hero ? -w * 0.45 : -w * 0.6,
                top: hero ? h * 0.02 : -h * 0.2,
                size: w * 1.25,
                color: _kIndigo.withValues(alpha: dark ? 0.24 : 0.17),
              ),
              glow(
                left: hero ? w * 0.3 : w * 0.45,
                top: hero ? h * 0.1 : -h * 0.12,
                size: w * 1.05,
                color: _kTeal.withValues(alpha: dark ? 0.15 : 0.15),
              ),
              glow(
                left: hero ? -w * 0.1 : -w * 0.25,
                top: hero ? h * 0.62 : h * 0.66,
                size: w * 1.15,
                color: (dark ? _kOrchid : _kAmber).withValues(alpha: dark ? 0.11 : 0.10),
              ),
            ],
          );
        },
      ),
    );
  }
}

/// Lays out a step as a top group and a bottom-anchored action group; the
/// parent passes a min-height so short content pins the actions to the
/// bottom while long content (or an open keyboard) simply scrolls.
class _StepLayout extends StatelessWidget {
  const _StepLayout({required this.top, required this.bottom, this.centerTop = false});

  final List<Widget> top;
  final List<Widget> bottom;

  /// Centers the top group in the space above the actions (welcome hero).
  final bool centerTop;

  @override
  Widget build(BuildContext context) {
    return Column(
      mainAxisAlignment: MainAxisAlignment.spaceBetween,
      crossAxisAlignment: CrossAxisAlignment.stretch,
      children: <Widget>[
        if (centerTop) const SizedBox.shrink(),
        Column(mainAxisSize: MainAxisSize.min, crossAxisAlignment: CrossAxisAlignment.stretch, children: top),
        Column(mainAxisSize: MainAxisSize.min, crossAxisAlignment: CrossAxisAlignment.stretch, children: bottom),
      ],
    );
  }
}

/// Staggered fade-and-rise entrance (desktop `bs-entry-rise`).
class _Rise extends StatefulWidget {
  const _Rise({required this.child, this.delay = Duration.zero});

  final Widget child;
  final Duration delay;

  @override
  State<_Rise> createState() => _RiseState();
}

class _RiseState extends State<_Rise> with SingleTickerProviderStateMixin {
  static const Duration _length = Duration(milliseconds: 650);

  late final AnimationController _controller = AnimationController(vsync: this, duration: widget.delay + _length);
  late final Animation<double> _curve = CurvedAnimation(
    parent: _controller,
    curve: Interval(
      widget.delay.inMicroseconds / (widget.delay + _length).inMicroseconds,
      1,
      curve: Curves.easeOutCubic,
    ),
  );
  bool _started = false;

  @override
  void didChangeDependencies() {
    super.didChangeDependencies();
    if (_started) return;
    _started = true;
    if (GlassQualityScope.reduceMotionOf(context)) {
      _controller.value = 1;
    } else {
      _controller.forward();
    }
  }

  @override
  void dispose() {
    _controller.dispose();
    super.dispose();
  }

  @override
  Widget build(BuildContext context) {
    return AnimatedBuilder(
      animation: _curve,
      child: widget.child,
      builder: (context, child) => Opacity(
        opacity: _curve.value,
        child: Transform.translate(offset: Offset(0, 12 * (1 - _curve.value)), child: child),
      ),
    );
  }
}

// =============================================================================
// Welcome hero
// =============================================================================

@immutable
class _Seat {
  const _Seat(this.row, this.col, {this.bot, this.active = false, this.waiting = false});

  final int row;
  final int col;
  final BotAvatarSpec? bot;
  final bool active;
  final bool waiting;
}

/// Mobile adaptation of the desktop `BotMatrix`: a 4×4 isometric seat floor
/// where most seats hold a bot, one is lit as "working" and one waits for the
/// next bot, with luminous data traces gliding along the gaps.
class _SeatMatrix extends StatefulWidget {
  const _SeatMatrix();

  static const List<_Seat> seats = <_Seat>[
    _Seat(0, 0, bot: BotAvatarSpec(BotAvatarColor.cyan, BotAvatarShape.visor)),
    _Seat(0, 1),
    _Seat(0, 2, bot: BotAvatarSpec(BotAvatarColor.amber, BotAvatarShape.round)),
    _Seat(0, 3),
    _Seat(1, 0),
    _Seat(1, 1, bot: BotAvatarSpec(BotAvatarColor.purple, BotAvatarShape.round), active: true),
    _Seat(1, 2),
    _Seat(1, 3, bot: BotAvatarSpec(BotAvatarColor.slate, BotAvatarShape.square)),
    _Seat(2, 0, bot: BotAvatarSpec(BotAvatarColor.coral, BotAvatarShape.bulb)),
    _Seat(2, 1),
    _Seat(2, 2, waiting: true),
    _Seat(2, 3),
    _Seat(3, 0),
    _Seat(3, 1, bot: BotAvatarSpec(BotAvatarColor.blue, BotAvatarShape.capsule)),
    _Seat(3, 2),
    _Seat(3, 3, bot: BotAvatarSpec(BotAvatarColor.green, BotAvatarShape.bulb)),
  ];

  static const double width = 330;
  static const double height = 226;
  static const double tile = 46;
  static const double gap = 12;
  static const int count = 4;
  static const double tilt = 0.56; // cos(56°), desktop rotateX(56deg)
  static const double diag = 0.70710678;
  static const double botSize = 34;
  static const Offset center = Offset(width / 2, height / 2 + 12);

  static double get span => count * tile + (count - 1) * gap;

  /// Tile center in plane coordinates (origin = plane center).
  static Offset plane(int row, int col) =>
      Offset(-span / 2 + col * (tile + gap) + tile / 2, -span / 2 + row * (tile + gap) + tile / 2);

  /// Matches `translate(center) · scale(1, tilt) · rotate(-π/4)`.
  static Offset project(Offset q) => center + Offset(diag * (q.dx + q.dy), tilt * diag * (q.dy - q.dx));

  @override
  State<_SeatMatrix> createState() => _SeatMatrixState();
}

class _SeatMatrixState extends State<_SeatMatrix> with SingleTickerProviderStateMixin {
  late final AnimationController _clock = AnimationController(vsync: this, duration: const Duration(seconds: 6));

  @override
  void didChangeDependencies() {
    super.didChangeDependencies();
    if (GlassQualityScope.reduceMotionOf(context)) {
      _clock
        ..stop()
        ..value = 0.2;
    } else if (!_clock.isAnimating) {
      _clock.repeat();
    }
  }

  @override
  void dispose() {
    _clock.dispose();
    super.dispose();
  }

  @override
  Widget build(BuildContext context) {
    final theme = BotSeatTheme.of(context);
    final seats = _SeatMatrix.seats;
    final occupied = <int>[
      for (var i = 0; i < seats.length; i++)
        if (seats[i].bot != null) i,
    ]..sort((a, b) => (seats[a].row - seats[a].col).compareTo(seats[b].row - seats[b].col));
    return ExcludeSemantics(
      child: FittedBox(
        fit: BoxFit.scaleDown,
        child: SizedBox(
          width: _SeatMatrix.width,
          height: _SeatMatrix.height,
          child: AnimatedBuilder(
            animation: _clock,
            builder: (context, _) {
              final t = _clock.value;
              return Stack(
                clipBehavior: Clip.none,
                children: <Widget>[
                  Positioned.fill(
                    child: CustomPaint(
                      painter: _SeatFloorPainter(t: t, dark: theme.isDark, ok: theme.palette.okBright),
                    ),
                  ),
                  for (final i in occupied) _bot(seats[i], i, t),
                ],
              );
            },
          ),
        ),
      ),
    );
  }

  Widget _bot(_Seat seat, int index, double t) {
    final at = _SeatMatrix.project(_SeatMatrix.plane(seat.row, seat.col));
    final bob = math.sin((t + index * 0.17) * 2 * math.pi) * 2.2;
    const size = _SeatMatrix.botSize;
    return Positioned(
      left: at.dx - size / 2,
      top: at.dy - size * 0.86 + bob,
      child: BotAvatar(spec: seat.bot!, size: size),
    );
  }
}

class _SeatFloorPainter extends CustomPainter {
  _SeatFloorPainter({required this.t, required this.dark, required this.ok});

  final double t;
  final bool dark;
  final Color ok;

  static const double _tile = _SeatMatrix.tile;
  static const double _gap = _SeatMatrix.gap;

  void _toPlane(Canvas canvas, {double dy = 0}) {
    const c = _SeatMatrix.center;
    canvas
      ..translate(c.dx, c.dy + dy)
      ..scale(1, _SeatMatrix.tilt)
      ..rotate(-math.pi / 4);
  }

  RRect _tileRect(_Seat seat, {double inflate = 0}) => RRect.fromRectAndRadius(
        Rect.fromCenter(
          center: _SeatMatrix.plane(seat.row, seat.col),
          width: _tile + inflate * 2,
          height: _tile + inflate * 2,
        ),
        Radius.circular(12 + inflate),
      );

  @override
  void paint(Canvas canvas, Size size) {
    final span = _SeatMatrix.span;
    final line = dark ? const Color(0x14FFFFFF) : const Color(0x17111318);
    final traceBase = dark ? const Color(0xB3FFFFFF) : const Color(0x80111318);
    final seats = _SeatMatrix.seats;

    // Perspective floor grid aligned with the seat gaps, fading out radially.
    canvas.save();
    _toPlane(canvas);
    final ext = span * 0.95;
    final grid = Paint()
      ..strokeWidth = 1
      ..shader = RadialGradient(
        colors: <Color>[line, line.withValues(alpha: 0)],
        stops: const <double>[0.35, 1],
      ).createShader(Rect.fromCircle(center: Offset.zero, radius: ext));
    for (var m = -1; m <= _SeatMatrix.count + 1; m++) {
      final v = -span / 2 - _gap / 2 + m * (_tile + _gap);
      canvas
        ..drawLine(Offset(v, -ext), Offset(v, ext), grid)
        ..drawLine(Offset(-ext, v), Offset(ext, v), grid);
    }

    // Data traces gliding along the gap lines.
    const traces = <(bool, int, double, double, Color?)>[
      (true, 0, 1.0, 0.1, _kTeal),
      (true, 2, 0.8, 0.55, null),
      (false, 1, 1.1, 0.3, _kIndigo),
      (false, 3, 0.9, 0.8, _kTeal),
    ];
    for (final (horizontal, slot, speed, phase0, tone) in traces) {
      final phase = (t * speed + phase0) % 1.0;
      final v = -span / 2 + (slot + 1) * (_tile + _gap) - _gap / 2;
      final reach = span * 0.72;
      final pos = -reach + phase * 2 * reach;
      final color = (tone ?? traceBase).withValues(alpha: (tone ?? traceBase).a * math.sin(phase * math.pi));
      const len = 56.0;
      final a = horizontal ? Offset(pos - len / 2, v) : Offset(v, pos - len / 2);
      final b = horizontal ? Offset(pos + len / 2, v) : Offset(v, pos + len / 2);
      canvas.drawLine(
        a,
        b,
        Paint()
          ..strokeWidth = 2
          ..strokeCap = StrokeCap.round
          ..shader = LinearGradient(colors: <Color>[color.withValues(alpha: 0), color, color.withValues(alpha: 0)])
              .createShader(Rect.fromPoints(a, b).inflate(1)),
      );
    }
    canvas.restore();

    // Seat thickness (a slab offset downward in screen space).
    canvas.save();
    _toPlane(canvas, dy: 4.5);
    final side = Paint()..color = dark ? const Color(0x12FFFFFF) : const Color(0x1C111318);
    for (final seat in seats) {
      if (!seat.waiting) canvas.drawRRect(_tileRect(seat), side);
    }
    canvas.restore();

    // Seat tops.
    canvas.save();
    _toPlane(canvas);
    final emptyFill = Paint()..color = dark ? const Color(0x0FFFFFFF) : const Color(0xB3FFFFFF);
    final takenFill = Paint()..color = dark ? const Color(0x1FFFFFFF) : const Color(0xFFFFFFFF);
    final rim = Paint()
      ..style = PaintingStyle.stroke
      ..strokeWidth = 1
      ..color = dark ? const Color(0x1AFFFFFF) : const Color(0x14111318);
    final breathe = 0.5 + 0.5 * math.sin(t * 2 * math.pi * 3);
    for (final seat in seats) {
      final rect = _tileRect(seat);
      if (seat.waiting) {
        canvas
          ..drawRRect(
            rect,
            Paint()
              ..style = PaintingStyle.stroke
              ..strokeWidth = 1.5
              ..color = dark ? const Color(0x38FFFFFF) : const Color(0x33111318),
          )
          ..drawCircle(rect.center, 3, Paint()..color = dark ? const Color(0x59FFFFFF) : const Color(0x4D111318));
        continue;
      }
      canvas
        ..drawRRect(rect, seat.bot != null ? takenFill : emptyFill)
        ..drawRRect(rect, rim);
      if (seat.active) {
        canvas.drawRRect(
          _tileRect(seat, inflate: 5),
          Paint()
            ..style = PaintingStyle.stroke
            ..strokeWidth = 1.6
            ..color = ok.withValues(alpha: 0.35 + 0.4 * breathe),
        );
      }
    }
    canvas.restore();

    // Contact shadows under each bot (screen space).
    for (final seat in seats) {
      if (seat.bot == null) continue;
      final at = _SeatMatrix.project(_SeatMatrix.plane(seat.row, seat.col)) + const Offset(0, 1);
      final rect = Rect.fromCenter(center: at, width: 30, height: 11);
      canvas.drawOval(
        rect,
        Paint()
          ..shader = RadialGradient(
            colors: <Color>[dark ? const Color(0x99000000) : const Color(0x33000000), const Color(0x00000000)],
          ).createShader(rect),
      );
    }
  }

  @override
  bool shouldRepaint(_SeatFloorPainter oldDelegate) =>
      oldDelegate.t != t || oldDelegate.dark != dark || oldDelegate.ok != ok;
}

class _HeroChip extends StatelessWidget {
  const _HeroChip({required this.icon, required this.label});

  final IconData icon;
  final String label;

  @override
  Widget build(BuildContext context) {
    final theme = BotSeatTheme.of(context);
    final p = theme.palette;
    final c = _EntryColors.of(p);
    return Container(
      height: 30,
      padding: const EdgeInsets.symmetric(horizontal: 12),
      decoration: BoxDecoration(
        color: c.chipBg,
        borderRadius: BorderRadius.circular(999),
        border: Border.all(color: c.tileRim),
      ),
      child: Row(
        mainAxisSize: MainAxisSize.min,
        children: <Widget>[
          Icon(icon, size: 14, color: p.muted),
          const SizedBox(width: 6),
          Text(
            label,
            style: theme.typography.secondary.copyWith(fontSize: 12, fontWeight: FontWeight.w500, color: p.text2),
          ),
        ],
      ),
    );
  }
}

// =============================================================================
// Form building blocks
// =============================================================================

/// Numbered stepper with connecting rails (desktop `bs-onb-steps`).
class _EntryStepper extends StatelessWidget {
  const _EntryStepper({required this.labels, required this.index});

  final List<String> labels;
  final int index;

  @override
  Widget build(BuildContext context) {
    final theme = BotSeatTheme.of(context);
    final p = theme.palette;
    final s = S.of(context);
    final reduce = GlassQualityScope.reduceMotionOf(context);
    final duration = reduce ? Duration.zero : const Duration(milliseconds: 260);
    final children = <Widget>[];
    for (var i = 0; i < labels.length; i++) {
      if (i > 0) {
        children.add(
          Expanded(
            child: AnimatedContainer(
              duration: duration,
              height: 1.5,
              margin: const EdgeInsets.symmetric(horizontal: 10),
              decoration: BoxDecoration(
                color: i <= index ? p.text.withValues(alpha: 0.7) : p.text.withValues(alpha: p.isDark ? 0.14 : 0.1),
                borderRadius: BorderRadius.circular(1),
              ),
            ),
          ),
        );
      }
      final done = i < index;
      final current = i == index;
      children.add(
        Row(
          mainAxisSize: MainAxisSize.min,
          children: <Widget>[
            AnimatedContainer(
              duration: duration,
              width: 24,
              height: 24,
              alignment: Alignment.center,
              decoration: BoxDecoration(
                shape: BoxShape.circle,
                color: done || current ? p.primary : const Color(0x00000000),
                border: done || current
                    ? null
                    : Border.all(color: p.text.withValues(alpha: p.isDark ? 0.22 : 0.18), width: 1.2),
                boxShadow: current
                    ? <BoxShadow>[
                        BoxShadow(
                          color: _kIndigo.withValues(alpha: p.isDark ? 0.45 : 0.32),
                          blurRadius: 12,
                          offset: const Offset(0, 3),
                        ),
                      ]
                    : const <BoxShadow>[],
              ),
              child: done
                  ? Icon(BotSeatIcons.check, size: 14, color: p.onPrimary)
                  : Text(
                      '${i + 1}',
                      style: theme.typography.tag.copyWith(fontSize: 11.5, color: current ? p.onPrimary : p.muted),
                    ),
            ),
            const SizedBox(width: 7),
            Text(
              labels[i],
              style: theme.typography.secondary.copyWith(
                fontSize: 12.5,
                fontWeight: current ? uiWeight(FontWeight.w600) : FontWeight.w500,
                color: current ? p.text : p.muted,
              ),
            ),
          ],
        ),
      );
    }
    return Semantics(
      label: s.tr(
        '第 ${index + 1} 步，共 ${labels.length} 步：${labels[index]}',
        'Step ${index + 1} of ${labels.length}: ${labels[index]}',
      ),
      excludeSemantics: true,
      child: Padding(
        padding: const EdgeInsets.symmetric(horizontal: 4),
        child: Row(children: children),
      ),
    );
  }
}

class _EntryHeading extends StatelessWidget {
  const _EntryHeading({required this.title, required this.subtitle});

  final String title;
  final String subtitle;

  @override
  Widget build(BuildContext context) {
    final theme = BotSeatTheme.of(context);
    return Padding(
      padding: const EdgeInsets.symmetric(horizontal: 4),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.start,
        children: <Widget>[
          Semantics(
            header: true,
            child: Text(title, style: theme.typography.largeTitle.copyWith(fontSize: 28, letterSpacing: -0.7)),
          ),
          const SizedBox(height: 6),
          Text(subtitle, style: theme.typography.body.copyWith(fontSize: 14, height: 1.45, color: theme.palette.text2)),
        ],
      ),
    );
  }
}

/// Frosted entry sheet (desktop `.bs-entry-panel`), static — no live blur.
class _EntryPanel extends StatelessWidget {
  const _EntryPanel({required this.children});

  final List<Widget> children;

  @override
  Widget build(BuildContext context) {
    final c = _EntryColors.of(BotSeatTheme.of(context).palette);
    return Container(
      padding: const EdgeInsets.fromLTRB(16, 18, 16, 18),
      decoration: BoxDecoration(
        borderRadius: BorderRadius.circular(26),
        gradient: LinearGradient(
          begin: Alignment.topCenter,
          end: Alignment.bottomCenter,
          colors: <Color>[c.panelTop, c.panelBottom],
        ),
        border: Border.all(color: c.panelRim),
        boxShadow: c.panelShadow,
      ),
      child: Column(crossAxisAlignment: CrossAxisAlignment.stretch, mainAxisSize: MainAxisSize.min, children: children),
    );
  }
}

class _FieldLabel extends StatelessWidget {
  const _FieldLabel(this.text);

  final String text;

  @override
  Widget build(BuildContext context) {
    final theme = BotSeatTheme.of(context);
    return Padding(
      padding: const EdgeInsets.fromLTRB(4, 0, 4, 8),
      child: Text(
        text,
        style: theme.typography.secondary.copyWith(fontWeight: FontWeight.w500, color: theme.palette.text2),
      ),
    );
  }
}

/// Tall, softly recessed field well with a leading glyph and focus ring
/// (desktop `.bs-entry-panel .bs-input`).
class _EntryField extends StatefulWidget {
  const _EntryField({
    required this.controller,
    required this.label,
    required this.placeholder,
    this.icon,
    this.fieldKey,
    this.focusNode,
    this.obscureText = false,
    this.keyboardType,
    this.textInputAction,
    this.onChanged,
    this.onSubmitted,
    this.trailing,
    this.invalid = false,
    this.mono = false,
  });

  final TextEditingController controller;
  final String label;
  final String placeholder;
  final IconData? icon;

  /// Key applied to the inner [EditableText] (tests: `enterText`).
  final Key? fieldKey;
  final FocusNode? focusNode;
  final bool obscureText;
  final TextInputType? keyboardType;
  final TextInputAction? textInputAction;
  final ValueChanged<String>? onChanged;
  final ValueChanged<String>? onSubmitted;
  final Widget? trailing;
  final bool invalid;
  final bool mono;

  @override
  State<_EntryField> createState() => _EntryFieldState();
}

class _EntryFieldState extends State<_EntryField> {
  FocusNode? _owned;

  FocusNode get _focus => widget.focusNode ?? (_owned ??= FocusNode());

  @override
  void initState() {
    super.initState();
    _focus.addListener(_onFocus);
  }

  @override
  void didUpdateWidget(_EntryField oldWidget) {
    super.didUpdateWidget(oldWidget);
    if (oldWidget.focusNode != widget.focusNode) {
      (oldWidget.focusNode ?? _owned)?.removeListener(_onFocus);
      _focus.addListener(_onFocus);
    }
  }

  void _onFocus() {
    if (mounted) setState(() {});
  }

  @override
  void dispose() {
    _focus.removeListener(_onFocus);
    _owned?.dispose();
    super.dispose();
  }

  @override
  Widget build(BuildContext context) {
    final theme = BotSeatTheme.of(context);
    final p = theme.palette;
    final c = _EntryColors.of(p);
    final focused = _focus.hasFocus;
    final reduce = GlassQualityScope.reduceMotionOf(context);
    final style =
        (widget.mono ? theme.typography.mono.copyWith(fontSize: 14) : theme.typography.body.copyWith(fontSize: 15))
            .copyWith(color: p.text);
    final Color rimColor = widget.invalid ? p.danger.withValues(alpha: 0.75) : (focused ? c.fieldRimFocus : c.fieldRim);
    return Column(
      crossAxisAlignment: CrossAxisAlignment.stretch,
      mainAxisSize: MainAxisSize.min,
      children: <Widget>[
        _FieldLabel(widget.label),
        GestureDetector(
          behavior: HitTestBehavior.opaque,
          onTap: _focus.requestFocus,
          child: AnimatedContainer(
            duration: reduce ? Duration.zero : const Duration(milliseconds: 180),
            curve: Curves.easeOutCubic,
            height: 50,
            padding: EdgeInsets.only(left: 14, right: widget.trailing == null ? 14 : 2),
            decoration: BoxDecoration(
              color: focused ? c.fieldBgFocus : c.fieldBg,
              borderRadius: BorderRadius.circular(15),
              border: Border.all(color: rimColor),
              boxShadow: focused
                  ? <BoxShadow>[
                      BoxShadow(
                        color: widget.invalid ? p.danger.withValues(alpha: 0.12) : c.fieldRing,
                        spreadRadius: 4,
                      ),
                    ]
                  : const <BoxShadow>[],
            ),
            child: Row(
              children: <Widget>[
                if (widget.icon != null) ...<Widget>[
                  Icon(widget.icon, size: 18, color: focused ? p.text : p.muted),
                  const SizedBox(width: 10),
                ],
                Expanded(
                  child: Stack(
                    alignment: AlignmentDirectional.centerStart,
                    children: <Widget>[
                      ValueListenableBuilder<TextEditingValue>(
                        valueListenable: widget.controller,
                        builder: (context, value, _) => value.text.isEmpty
                            ? Text(
                                widget.placeholder,
                                style: style.copyWith(color: p.muted.withValues(alpha: 0.85)),
                                maxLines: 1,
                                overflow: TextOverflow.ellipsis,
                              )
                            : const SizedBox.shrink(),
                      ),
                      KeyedSubtree(
                        key: widget.fieldKey,
                        child: BotSeatTextInput(
                          controller: widget.controller,
                          focusNode: _focus,
                          style: style,
                          obscureText: widget.obscureText,
                          keyboardType: widget.keyboardType,
                          textInputAction: widget.textInputAction,
                          onChanged: widget.onChanged,
                          onSubmitted: widget.onSubmitted,
                        ),
                      ),
                    ],
                  ),
                ),
                if (widget.trailing != null) widget.trailing!,
              ],
            ),
          ),
        ),
      ],
    );
  }
}

class _FieldIconButton extends StatelessWidget {
  const _FieldIconButton({super.key, required this.icon, required this.semanticLabel, required this.onTap});

  final IconData icon;
  final String semanticLabel;
  final VoidCallback onTap;

  @override
  Widget build(BuildContext context) {
    return Semantics(
      button: true,
      label: semanticLabel,
      excludeSemantics: true,
      child: GestureDetector(
        behavior: HitTestBehavior.opaque,
        onTap: () {
          playHaptic(HapticEffect.selection);
          onTap();
        },
        child: SizedBox.square(
          dimension: BotSeatMetrics.minTouchTarget,
          child: Center(child: Icon(icon, size: 18, color: BotSeatTheme.of(context).palette.muted)),
        ),
      ),
    );
  }
}

/// Glossy colour orb icon (desktop `.bs-entry-choice-icon`).
class _Orb extends StatelessWidget {
  const _Orb({required this.color, this.icon, this.glyph, this.size = 38});

  final Color color;
  final IconData? icon;
  final String? glyph;
  final double size;

  @override
  Widget build(BuildContext context) {
    final theme = BotSeatTheme.of(context);
    final radius = BorderRadius.circular(size * 0.32);
    const fg = Color(0xFFFFFFFF);
    return Container(
      width: size,
      height: size,
      decoration: BoxDecoration(
        borderRadius: radius,
        gradient: LinearGradient(
          begin: Alignment.topCenter,
          end: Alignment.bottomCenter,
          colors: <Color>[Color.lerp(color, const Color(0xFFFFFFFF), 0.22)!, color],
        ),
        boxShadow: <BoxShadow>[
          BoxShadow(
            color: color.withValues(alpha: 0.35),
            blurRadius: 12,
            offset: const Offset(0, 5),
            spreadRadius: -4,
          ),
        ],
      ),
      child: Stack(
        children: <Widget>[
          Positioned(
            left: 1,
            right: 1,
            top: 1,
            height: size / 2,
            child: DecoratedBox(
              decoration: BoxDecoration(
                borderRadius: BorderRadius.vertical(
                  top: Radius.circular(size * 0.3),
                  bottom: Radius.circular(size * 0.2),
                ),
                gradient: const LinearGradient(
                  begin: Alignment.topCenter,
                  end: Alignment.bottomCenter,
                  colors: <Color>[Color(0x40FFFFFF), Color(0x00FFFFFF)],
                ),
              ),
            ),
          ),
          Center(
            child: glyph != null
                ? Text(
                    glyph!,
                    style: theme.typography.rowTitle.copyWith(
                      fontSize: size * 0.44,
                      color: fg,
                      fontWeight: uiWeight(FontWeight.w700),
                    ),
                  )
                : Icon(icon, size: size * 0.5, color: fg),
          ),
        ],
      ),
    );
  }
}

/// Segmented `http://` / `https://` protocol selector styled to match `_EntryField`.
class _ProtocolSelector extends StatelessWidget {
  const _ProtocolSelector({required this.scheme, required this.onChanged});

  final String scheme;
  final ValueChanged<String> onChanged;

  @override
  Widget build(BuildContext context) {
    final theme = BotSeatTheme.of(context);
    final p = theme.palette;
    final c = _EntryColors.of(p);
    final reduce = GlassQualityScope.reduceMotionOf(context);
    final duration = reduce ? Duration.zero : const Duration(milliseconds: 180);

    Widget option(String value, String label, IconData icon) {
      final selected = scheme == value;
      return Expanded(
        child: Semantics(
          button: true,
          selected: selected,
          label: label,
          excludeSemantics: true,
          child: GestureDetector(
            key: ValueKey<String>('sign-in-scheme-$value'),
            behavior: HitTestBehavior.opaque,
            onTap: () {
              if (!selected) {
                playHaptic(HapticEffect.selection);
                onChanged(value);
              }
            },
            child: AnimatedContainer(
              duration: duration,
              curve: Curves.easeOutCubic,
              height: 40,
              decoration: BoxDecoration(
                color: selected ? c.tileBgActive : const Color(0x00000000),
                borderRadius: BorderRadius.circular(11),
                border: selected ? Border.all(color: c.fieldRim) : null,
                boxShadow: selected
                    ? const <BoxShadow>[BoxShadow(color: Color(0x14000000), blurRadius: 6, offset: Offset(0, 2))]
                    : const <BoxShadow>[],
              ),
              child: Row(
                mainAxisAlignment: MainAxisAlignment.center,
                children: <Widget>[
                  Icon(icon, size: 15, color: selected ? p.text : p.muted),
                  const SizedBox(width: 6),
                  Text(
                    label,
                    style: theme.typography.mono.copyWith(
                      fontSize: 13.5,
                      fontWeight: selected ? uiWeight(FontWeight.w600) : FontWeight.w500,
                      color: selected ? p.text : p.muted,
                    ),
                  ),
                ],
              ),
            ),
          ),
        ),
      );
    }

    return Container(
      padding: const EdgeInsets.all(4),
      decoration: BoxDecoration(
        color: c.fieldBg,
        borderRadius: BorderRadius.circular(15),
        border: Border.all(color: c.fieldRim),
      ),
      child: Row(
        children: <Widget>[
          option('http', 'http://', BotSeatIcons.globe),
          const SizedBox(width: 4),
          option('https', 'https://', BotSeatIcons.lock),
        ],
      ),
    );
  }
}

/// One-line destination summary under the enterprise switch.
class _RouteHint extends StatelessWidget {
  const _RouteHint({required this.enterprise, required this.text});

  final bool enterprise;
  final String text;

  @override
  Widget build(BuildContext context) {
    final theme = BotSeatTheme.of(context);
    final p = theme.palette;
    final dot = enterprise ? p.status(StatusTone.pendingAcceptance).foreground : p.okBright;
    final reduce = GlassQualityScope.reduceMotionOf(context);
    return AnimatedSwitcher(
      duration: reduce ? Duration.zero : const Duration(milliseconds: 200),
      child: Padding(
        key: ValueKey<String>(text),
        padding: const EdgeInsets.symmetric(horizontal: 6),
        child: Row(
          crossAxisAlignment: CrossAxisAlignment.start,
          children: <Widget>[
            Padding(
              padding: const EdgeInsets.only(top: 5),
              child: Container(
                width: 6,
                height: 6,
                decoration: BoxDecoration(color: dot, shape: BoxShape.circle),
              ),
            ),
            const SizedBox(width: 8),
            Expanded(
              child: Text(text, style: theme.typography.secondary.copyWith(color: p.text2, height: 1.4)),
            ),
          ],
        ),
      ),
    );
  }
}

/// Enterprise invite card shown above the server panel.
class _InviteBanner extends StatelessWidget {
  const _InviteBanner({super.key, required this.title, required this.message, required this.code});

  final String title;
  final String message;
  final String code;

  @override
  Widget build(BuildContext context) {
    final theme = BotSeatTheme.of(context);
    final p = theme.palette;
    final tone = p.status(StatusTone.pendingAcceptance);
    return Container(
      padding: const EdgeInsets.all(14),
      decoration: BoxDecoration(
        color: tone.background,
        borderRadius: BorderRadius.circular(22),
        border: Border.all(color: tone.foreground.withValues(alpha: 0.25)),
      ),
      child: Row(
        crossAxisAlignment: CrossAxisAlignment.start,
        children: <Widget>[
          _Orb(color: tone.foreground, icon: BotSeatIcons.shield, size: 36),
          const SizedBox(width: 12),
          Expanded(
            child: Column(
              crossAxisAlignment: CrossAxisAlignment.start,
              mainAxisSize: MainAxisSize.min,
              children: <Widget>[
                Text(title, style: theme.typography.rowTitle),
                const SizedBox(height: 3),
                Text(message, style: theme.typography.secondary.copyWith(color: p.text2, height: 1.4)),
                const SizedBox(height: 8),
                Container(
                  padding: const EdgeInsets.symmetric(horizontal: 10, vertical: 4),
                  decoration: BoxDecoration(
                    color: tone.foreground.withValues(alpha: 0.12),
                    borderRadius: BorderRadius.circular(999),
                  ),
                  child: Text(code, style: theme.typography.mono.copyWith(fontSize: 11.5, color: tone.foreground)),
                ),
              ],
            ),
          ),
        ],
      ),
    );
  }
}

/// Connected server summary at the top of the credentials panel.
class _ServerContext extends StatelessWidget {
  const _ServerContext({
    required this.enterprise,
    required this.spaceLabel,
    required this.detail,
    required this.changeLabel,
    this.enterpriseName,
    this.onChange,
  });

  final bool enterprise;
  final String spaceLabel;
  final String? enterpriseName;
  final String detail;
  final String changeLabel;
  final VoidCallback? onChange;

  @override
  Widget build(BuildContext context) {
    final theme = BotSeatTheme.of(context);
    final p = theme.palette;
    final c = _EntryColors.of(p);
    final tone = enterprise
        ? p.status(StatusTone.pendingAcceptance)
        : StatusColors(p.text2, p.text.withValues(alpha: p.isDark ? 0.08 : 0.05));
    final name = enterpriseName;
    final badge = enterprise && name != null && name.isNotEmpty ? '$spaceLabel · $name' : spaceLabel;
    return Container(
      padding: const EdgeInsets.fromLTRB(12, 10, 4, 10),
      decoration: BoxDecoration(
        color: c.tileBg,
        borderRadius: BorderRadius.circular(18),
        border: Border.all(color: c.tileRim),
      ),
      child: Row(
        children: <Widget>[
          _Orb(
            color: enterprise ? tone.foreground : _kIndigo,
            icon: enterprise ? _EntryIcons.domain : _EntryIcons.dns,
            size: 36,
          ),
          const SizedBox(width: 12),
          Expanded(
            child: Column(
              crossAxisAlignment: CrossAxisAlignment.start,
              mainAxisSize: MainAxisSize.min,
              children: <Widget>[
                Container(
                  key: const ValueKey<String>('sign-in-space-badge'),
                  height: 22,
                  padding: const EdgeInsets.symmetric(horizontal: 8),
                  decoration: BoxDecoration(color: tone.background, borderRadius: BorderRadius.circular(999)),
                  child: Row(
                    mainAxisSize: MainAxisSize.min,
                    children: <Widget>[
                      Container(
                        width: 6,
                        height: 6,
                        decoration: BoxDecoration(
                          color: enterprise ? tone.foreground : p.okBright,
                          shape: BoxShape.circle,
                        ),
                      ),
                      const SizedBox(width: 5),
                      Flexible(
                        child: Text(
                          badge,
                          maxLines: 1,
                          overflow: TextOverflow.ellipsis,
                          style: theme.typography.tag.copyWith(fontSize: 11.5, color: tone.foreground),
                        ),
                      ),
                    ],
                  ),
                ),
                const SizedBox(height: 5),
                Text(
                  detail,
                  maxLines: 1,
                  overflow: TextOverflow.ellipsis,
                  style: theme.typography.mono.copyWith(fontSize: 12, color: p.muted),
                ),
              ],
            ),
          ),
          if (onChange != null)
            Semantics(
              button: true,
              label: changeLabel,
              excludeSemantics: true,
              child: GestureDetector(
                behavior: HitTestBehavior.opaque,
                onTap: () {
                  playHaptic(HapticEffect.lightTap);
                  onChange!();
                },
                child: SizedBox(
                  height: BotSeatMetrics.minTouchTarget,
                  child: Padding(
                    padding: const EdgeInsets.symmetric(horizontal: 10),
                    child: Center(
                      widthFactor: 1,
                      child: Text(
                        changeLabel,
                        style: theme.typography.secondary.copyWith(
                          color: p.link,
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
    );
  }
}

@immutable
class _ProviderInfo {
  const _ProviderInfo(this.name, this.description, this.color, {this.glyph, this.icon});

  final String name;
  final String description;
  final Color color;
  final String? glyph;
  final IconData? icon;
}

/// Provider choice tile (desktop `.bs-ai-choice`) with a crisp active ring.
class _ProviderTile extends StatelessWidget {
  const _ProviderTile({super.key, required this.info, required this.selected, this.onTap});

  final _ProviderInfo info;
  final bool selected;
  final VoidCallback? onTap;

  @override
  Widget build(BuildContext context) {
    final theme = BotSeatTheme.of(context);
    final p = theme.palette;
    final c = _EntryColors.of(p);
    final reduce = GlassQualityScope.reduceMotionOf(context);
    final duration = reduce ? Duration.zero : const Duration(milliseconds: 200);
    return Semantics(
      button: true,
      selected: selected,
      enabled: onTap != null,
      label: '${info.name}, ${info.description}',
      excludeSemantics: true,
      child: GestureDetector(
        behavior: HitTestBehavior.opaque,
        onTap: onTap == null
            ? null
            : () {
                playHaptic(HapticEffect.selection);
                onTap!();
              },
        child: AnimatedOpacity(
          duration: duration,
          opacity: onTap == null && !selected ? 0.5 : 1,
          child: AnimatedContainer(
            duration: duration,
            curve: Curves.easeOutCubic,
            constraints: const BoxConstraints(minHeight: 60),
            padding: const EdgeInsets.fromLTRB(10, 10, 10, 10),
            decoration: BoxDecoration(
              color: selected ? c.tileBgActive : c.tileBg,
              borderRadius: BorderRadius.circular(18),
              border: Border.all(
                color: selected ? p.text.withValues(alpha: p.isDark ? 0.75 : 0.85) : c.tileRim,
                width: selected ? 1.5 : 1,
              ),
              boxShadow: selected && !p.isDark
                  ? const <BoxShadow>[
                      BoxShadow(color: Color(0x14000000), blurRadius: 14, offset: Offset(0, 6), spreadRadius: -4),
                    ]
                  : const <BoxShadow>[],
            ),
            child: Row(
              children: <Widget>[
                _Orb(color: info.color, glyph: info.glyph, icon: info.icon, size: 34),
                const SizedBox(width: 10),
                Expanded(
                  child: Column(
                    crossAxisAlignment: CrossAxisAlignment.start,
                    mainAxisSize: MainAxisSize.min,
                    children: <Widget>[
                      Text(
                        info.name,
                        maxLines: 1,
                        overflow: TextOverflow.ellipsis,
                        style: theme.typography.rowTitle.copyWith(fontSize: 14),
                      ),
                      const SizedBox(height: 1),
                      Text(
                        info.description,
                        maxLines: 1,
                        overflow: TextOverflow.ellipsis,
                        style: theme.typography.caption,
                      ),
                    ],
                  ),
                ),
                AnimatedOpacity(
                  duration: duration,
                  opacity: selected ? 1 : 0,
                  child: Container(
                    width: 18,
                    height: 18,
                    decoration: BoxDecoration(color: p.primary, shape: BoxShape.circle),
                    child: Icon(BotSeatIcons.check, size: 12, color: p.onPrimary),
                  ),
                ),
              ],
            ),
          ),
        ),
      ),
    );
  }
}

/// Inline AI connection feedback pill.
class _StatusLine extends StatelessWidget {
  const _StatusLine({super.key, required this.tone, required this.message, this.icon, this.busy = false});

  final NoticeTone tone;
  final String message;
  final IconData? icon;
  final bool busy;

  @override
  Widget build(BuildContext context) {
    final theme = BotSeatTheme.of(context);
    final p = theme.palette;
    final fg = switch (tone) {
      NoticeTone.info => p.link,
      NoticeTone.warning => p.warn,
      NoticeTone.danger => p.danger,
      NoticeTone.success => p.ok,
    };
    return Semantics(
      liveRegion: true,
      child: Container(
        padding: const EdgeInsets.fromLTRB(12, 10, 12, 10),
        decoration: BoxDecoration(
          color: fg.withValues(alpha: p.isDark ? 0.16 : 0.09),
          borderRadius: BorderRadius.circular(14),
          border: Border.all(color: fg.withValues(alpha: 0.22), width: 0.5),
        ),
        child: Row(
          children: <Widget>[
            if (busy) _Spinner(color: fg) else Icon(icon ?? BotSeatIcons.info, size: 16, color: fg),
            const SizedBox(width: 9),
            Expanded(
              child: Text(message, style: theme.typography.secondary.copyWith(color: p.text2)),
            ),
          ],
        ),
      ),
    );
  }
}

class _Footnote extends StatelessWidget {
  const _Footnote(this.text);

  final String text;

  @override
  Widget build(BuildContext context) {
    final theme = BotSeatTheme.of(context);
    return Padding(
      padding: const EdgeInsets.symmetric(horizontal: 12),
      child: Text(
        text,
        textAlign: TextAlign.center,
        style: theme.typography.caption.copyWith(color: theme.palette.muted),
      ),
    );
  }
}

/// Luminous primary pill / quiet secondary pill (desktop `.bs-btn[data-size=lg]`)
/// with press scale and an inline spinner while [busy].
class _EntryButton extends StatefulWidget {
  const _EntryButton({
    super.key,
    required this.label,
    this.onPressed,
    this.secondary = false,
    this.busy = false,
    this.trailingIcon,
    this.haptic = HapticEffect.mediumImpact,
  });

  final String label;
  final VoidCallback? onPressed;
  final bool secondary;
  final bool busy;
  final IconData? trailingIcon;
  final HapticEffect haptic;

  @override
  State<_EntryButton> createState() => _EntryButtonState();
}

class _EntryButtonState extends State<_EntryButton> {
  bool _down = false;

  void _setDown(bool value) {
    if (_down != value) setState(() => _down = value);
  }

  @override
  Widget build(BuildContext context) {
    final theme = BotSeatTheme.of(context);
    final p = theme.palette;
    final c = _EntryColors.of(p);
    final enabled = widget.onPressed != null && !widget.busy;
    final reduce = GlassQualityScope.reduceMotionOf(context);
    final fg = widget.secondary ? p.text : p.onPrimary;
    final BoxDecoration decoration;
    if (widget.secondary) {
      decoration = BoxDecoration(
        color: p.isDark ? const Color(0x1AFFFFFF) : const Color(0xD9FFFFFF),
        borderRadius: BorderRadius.circular(999),
        border: Border.all(color: c.tileRim),
      );
    } else {
      decoration = BoxDecoration(
        borderRadius: BorderRadius.circular(999),
        gradient: LinearGradient(
          begin: Alignment.topCenter,
          end: Alignment.bottomCenter,
          colors: <Color>[
            Color.lerp(p.primary, p.isDark ? const Color(0xFF000000) : const Color(0xFFFFFFFF), 0.16)!,
            p.primary,
          ],
        ),
        boxShadow: enabled
            ? <BoxShadow>[
                BoxShadow(
                  color: p.isDark ? const Color(0x24FFFFFF) : const Color(0x47000000),
                  blurRadius: 24,
                  offset: const Offset(0, 10),
                  spreadRadius: -10,
                ),
                if (!p.isDark) const BoxShadow(color: Color(0x1A000000), blurRadius: 3, offset: Offset(0, 1)),
              ]
            : const <BoxShadow>[],
      );
    }
    return Semantics(
      button: true,
      enabled: enabled,
      label: widget.label,
      excludeSemantics: true,
      child: GestureDetector(
        behavior: HitTestBehavior.opaque,
        onTapDown: enabled ? (_) => _setDown(true) : null,
        onTapUp: enabled ? (_) => _setDown(false) : null,
        onTapCancel: () => _setDown(false),
        onTap: !enabled
            ? null
            : () {
                playHaptic(widget.haptic);
                widget.onPressed!();
              },
        child: AnimatedScale(
          duration: reduce ? Duration.zero : const Duration(milliseconds: 120),
          scale: _down ? 0.97 : 1,
          child: AnimatedOpacity(
            duration: reduce ? Duration.zero : const Duration(milliseconds: 150),
            opacity: enabled || widget.busy ? 1 : 0.4,
            child: Container(
              height: 52,
              padding: const EdgeInsets.symmetric(horizontal: 20),
              decoration: decoration,
              child: Row(
                mainAxisAlignment: MainAxisAlignment.center,
                children: <Widget>[
                  if (widget.busy) ...<Widget>[_Spinner(color: fg), const SizedBox(width: 9)],
                  Flexible(
                    child: Text(
                      widget.label,
                      maxLines: 1,
                      overflow: TextOverflow.ellipsis,
                      style: theme.typography.button.copyWith(fontSize: 15, letterSpacing: 0.1, color: fg),
                    ),
                  ),
                  if (!widget.busy && widget.trailingIcon != null) ...<Widget>[
                    const SizedBox(width: 6),
                    Icon(widget.trailingIcon, size: 18, color: fg),
                  ],
                ],
              ),
            ),
          ),
        ),
      ),
    );
  }
}

/// Small indeterminate arc spinner (no Material/Cupertino dependency).
class _Spinner extends StatefulWidget {
  const _Spinner({required this.color});

  final Color color;

  @override
  State<_Spinner> createState() => _SpinnerState();
}

class _SpinnerState extends State<_Spinner> with SingleTickerProviderStateMixin {
  late final AnimationController _controller = AnimationController(
    vsync: this,
    duration: const Duration(milliseconds: 850),
  )..repeat();

  @override
  void dispose() {
    _controller.dispose();
    super.dispose();
  }

  @override
  Widget build(BuildContext context) {
    return RotationTransition(
      turns: _controller,
      child: CustomPaint(size: const Size.square(16), painter: _ArcPainter(widget.color)),
    );
  }
}

class _ArcPainter extends CustomPainter {
  _ArcPainter(this.color);

  final Color color;

  @override
  void paint(Canvas canvas, Size size) {
    final rect = (Offset.zero & size).deflate(1.2);
    canvas
      ..drawArc(
        rect,
        0,
        math.pi * 2,
        false,
        Paint()
          ..style = PaintingStyle.stroke
          ..strokeWidth = 2
          ..color = color.withValues(alpha: 0.22),
      )
      ..drawArc(
        rect,
        -math.pi / 2,
        math.pi * 1.4,
        false,
        Paint()
          ..style = PaintingStyle.stroke
          ..strokeWidth = 2
          ..strokeCap = StrokeCap.round
          ..color = color,
      );
  }

  @override
  bool shouldRepaint(_ArcPainter oldDelegate) => oldDelegate.color != color;
}
