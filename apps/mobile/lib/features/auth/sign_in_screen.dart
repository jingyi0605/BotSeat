import 'dart:async';

import 'package:botseat_mobile/design_system/design_system.dart';
import 'package:botseat_mobile/features/settings/shell_kit.dart';
import 'package:botseat_mobile/l10n/app_strings.dart';
import 'package:botseat_mobile/router/app_routes.dart';
import 'package:botseat_mobile/state/app_state.dart';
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

/// Result of probing a server address.
@immutable
class ServerProbeResult {
  const ServerProbeResult({required this.ok, this.serverVersion, this.enterpriseName, this.error});

  final bool ok;
  final String? serverVersion;
  final String? enterpriseName;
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
class SignInScreen extends StatefulWidget {
  const SignInScreen({super.key, this.inviteLink, this.delegate = const PreviewSignInDelegate(), this.initialStep});

  /// `botseat://app/v1/enterprise/join?hub=...&invite=...`.
  final String? inviteLink;
  final SignInDelegate delegate;
  final SignInStep? initialStep;

  @override
  State<SignInScreen> createState() => _SignInScreenState();
}

enum _AiTest { idle, testing, ok, failed }

class _SignInScreenState extends State<SignInScreen> {
  late final EnterpriseInvite? _invite = EnterpriseInvite.tryParse(widget.inviteLink);
  late SignInStep _step = widget.initialStep ?? (_invite != null ? SignInStep.server : SignInStep.welcome);
  late final TextEditingController _server = TextEditingController(text: _invite?.hubUrl ?? 'https://');
  final TextEditingController _username = TextEditingController();
  final TextEditingController _password = TextEditingController();
  final TextEditingController _apiKey = TextEditingController();
  late bool _enterprise = _invite != null;
  bool _busy = false;
  String? _error;
  ServerProbeResult? _probe;
  String _aiProvider = 'Anthropic';
  _AiTest _aiTest = _AiTest.idle;
  int _aiAttempt = 0;

  @override
  void dispose() {
    _server.dispose();
    _username.dispose();
    _password.dispose();
    _apiKey.dispose();
    super.dispose();
  }

  String _errorText(S s, String code) => switch (code) {
        'invalid_url' => s.tr('请输入以 https:// 开头的有效地址', 'Enter a valid address starting with https://'),
        'unreachable' => s.tr('无法连接到服务器，请检查地址或网络', 'Cannot reach the server; check the address or network'),
        'missing_credentials' => s.tr('请输入用户名和密码', 'Enter your username and password'),
        'invalid_credentials' => s.tr('用户名或密码不正确', 'Incorrect username or password'),
        _ => code,
      };

  Future<void> _probeServer() async {
    final s = S.of(context);
    setState(() {
      _busy = true;
      _error = null;
    });
    final result = await widget.delegate.probe(_server.text.trim(), enterprise: _enterprise);
    if (!mounted) return;
    setState(() {
      _busy = false;
      _probe = result;
      if (result.ok) {
        _step = SignInStep.credentials;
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
    final url = _server.text.trim();
    final result = await widget.delegate.signIn(
      url: url,
      username: _username.text,
      password: _password.text,
      enterprise: _enterprise,
      inviteCode: _invite?.inviteCode,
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
    controller.addSpace(SavedSpace(
      id: _enterprise ? 'space-ent-$host' : 'space-personal-$host',
      kind: _enterprise ? SpaceKind.enterprise : SpaceKind.personal,
      name: _enterprise ? LocalizedText.same(enterpriseName) : const LocalizedText('个人空间', 'Personal'),
      serverUrl: url,
      enterpriseName: _enterprise ? enterpriseName : null,
    ));
    controller.signIn(user: result.user!, serverUrl: url, mode: widget.delegate.connectionMode);
    setState(() => _busy = false);
    if (result.needsAiSetup && !_enterprise) {
      setState(() => _step = SignInStep.aiSetup);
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
          _step = SignInStep.welcome;
        case SignInStep.credentials:
          _step = SignInStep.server;
        case SignInStep.aiSetup:
          _step = SignInStep.credentials;
      }
    });
  }

  @override
  Widget build(BuildContext context) {
    final s = S.of(context);
    final Widget body = switch (_step) {
      SignInStep.welcome => _welcome(context),
      SignInStep.server => _serverStep(context),
      SignInStep.credentials => _credentialsStep(context),
      SignInStep.aiSetup => _aiSetupStep(context),
    };
    return ShellPage(
      key: ValueKey<String>('sign-in-${_step.name}'),
      showBack: false,
      leading: _step == SignInStep.welcome || _step == SignInStep.aiSetup
          ? null
          : ShellBackButton(onPressed: _back),
      title: _step == SignInStep.welcome ? null : s.tr('登录 BotSeat', 'Sign in to BotSeat'),
      children: <Widget>[
        _StepDots(index: _step.index),
        body,
      ],
    );
  }

  Widget _welcome(BuildContext context) {
    final s = S.of(context);
    final theme = BotSeatTheme.of(context);
    return Column(
      crossAxisAlignment: CrossAxisAlignment.stretch,
      children: <Widget>[
        const SizedBox(height: 40),
        const Center(
          child: Row(
            mainAxisSize: MainAxisSize.min,
            children: <Widget>[
              BotAvatar(spec: BotAvatarSpec(BotAvatarColor.coral, BotAvatarShape.bulb), size: 64),
              SizedBox(width: 6),
              BotAvatar(spec: BotAvatarSpec(BotAvatarColor.cyan, BotAvatarShape.visor), size: 64),
              SizedBox(width: 6),
              BotAvatar(spec: BotAvatarSpec(BotAvatarColor.purple, BotAvatarShape.round), size: 64),
            ],
          ),
        ),
        const SizedBox(height: 24),
        Text('BotSeat', style: theme.typography.largeTitle.copyWith(fontSize: 34), textAlign: TextAlign.center),
        const SizedBox(height: 8),
        Padding(
          padding: const EdgeInsets.symmetric(horizontal: 36),
          child: Text(
            s.tr('你的机器人同事：会调研、写代码、管日程，随时在手机上协作。',
                'Your bot coworkers research, code and plan — collaborate from your phone.'),
            style: theme.typography.body.copyWith(color: theme.palette.text2),
            textAlign: TextAlign.center,
          ),
        ),
        const SizedBox(height: 36),
        Padding(
          padding: const EdgeInsets.symmetric(horizontal: 24),
          child: PrimaryActionPill(
            key: const ValueKey<String>('sign-in-start'),
            label: s.tr('开始使用', 'Get started'),
            expand: true,
            onPressed: () => setState(() => _step = SignInStep.server),
          ),
        ),
      ],
    );
  }

  Widget _serverStep(BuildContext context) {
    final s = S.of(context);
    final theme = BotSeatTheme.of(context);
    return Column(
      crossAxisAlignment: CrossAxisAlignment.stretch,
      children: <Widget>[
        _StepTitle(
          title: s.tr('连接服务器', 'Connect a server'),
          subtitle: s.tr('输入你的 BotSeat 服务器地址；企业员工勾选“连接到企业”。',
              'Enter your BotSeat server address; employees tick "Connect to enterprise".'),
        ),
        if (_invite != null)
          ShellNotice(
            key: const ValueKey<String>('sign-in-invite-banner'),
            tone: NoticeTone.info,
            icon: BotSeatIcons.shield,
            title: s.tr('你收到了企业邀请', 'You have an enterprise invite'),
            message: s.tr('将连接到 ${displayHost(_invite.hubUrl)}，登录后自动加入企业（邀请码 ${_invite.inviteCode}）。',
                'Connecting to ${displayHost(_invite.hubUrl)}; you join automatically after sign-in (code ${_invite.inviteCode}).'),
          ),
        ShellTextField(
          controller: _server,
          label: _enterprise ? s.tr('BotSeat Hub 地址', 'BotSeat Hub address') : s.tr('服务器地址', 'Server address'),
          placeholder: 'https://botseat.example.com',
          keyboardType: TextInputType.url,
          fieldKey: const ValueKey<String>('sign-in-server-field'),
          onSubmitted: (_) => _probeServer(),
        ),
        Padding(
          padding: const EdgeInsets.symmetric(horizontal: BotSeatMetrics.cardInset),
          child: _CheckRow(
            key: const ValueKey<String>('sign-in-enterprise-check'),
            checked: _enterprise,
            label: s.tr('连接到企业', 'Connect to enterprise'),
            hint: s.tr('勾选后连接 BotSeat Hub，只能使用企业统一提供的模型', 'Connects to BotSeat Hub; only enterprise-provided models are used'),
            onChanged: (v) => setState(() => _enterprise = v),
          ),
        ),
        if (_error != null) ShellNotice(key: const ValueKey<String>('sign-in-error'), tone: NoticeTone.danger, message: _error!),
        const SizedBox(height: 10),
        Padding(
          padding: const EdgeInsets.symmetric(horizontal: 24),
          child: PrimaryActionPill(
            key: const ValueKey<String>('sign-in-probe'),
            label: _busy ? s.tr('正在检测…', 'Checking…') : s.tr('下一步', 'Next'),
            expand: true,
            onPressed: _busy ? null : _probeServer,
          ),
        ),
        Padding(
          padding: const EdgeInsets.fromLTRB(28, 10, 28, 0),
          child: Text(
            s.tr('个人空间连接独立的 BotSeat Server；企业空间连接 BotSeat Hub。',
                'Personal spaces connect to your own BotSeat Server; enterprise spaces connect to BotSeat Hub.'),
            style: theme.typography.caption,
            textAlign: TextAlign.center,
          ),
        ),
      ],
    );
  }

  Widget _credentialsStep(BuildContext context) {
    final s = S.of(context);
    return Column(
      crossAxisAlignment: CrossAxisAlignment.stretch,
      children: <Widget>[
        _StepTitle(
          title: s.tr('登录账号', 'Sign in'),
          subtitle: s.tr(
            '${_enterprise ? '企业' : '服务器'} ${displayHost(_server.text.trim())}${_probe?.serverVersion == null ? '' : ' · ${_probe!.serverVersion}'}',
            '${_enterprise ? 'Enterprise' : 'Server'} ${displayHost(_server.text.trim())}${_probe?.serverVersion == null ? '' : ' · ${_probe!.serverVersion}'}',
          ),
        ),
        ShellTextField(
          controller: _username,
          label: s.tr('用户名', 'Username'),
          placeholder: s.tr('用户名或邮箱', 'Username or email'),
          fieldKey: const ValueKey<String>('sign-in-username'),
        ),
        ShellTextField(
          controller: _password,
          label: s.tr('密码', 'Password'),
          placeholder: '••••••••',
          obscureText: true,
          fieldKey: const ValueKey<String>('sign-in-password'),
          onSubmitted: (_) => _signIn(),
        ),
        if (_error != null) ShellNotice(key: const ValueKey<String>('sign-in-error'), tone: NoticeTone.danger, message: _error!),
        const SizedBox(height: 10),
        Padding(
          padding: const EdgeInsets.symmetric(horizontal: 24),
          child: PrimaryActionPill(
            key: const ValueKey<String>('sign-in-submit'),
            label: _busy ? s.tr('正在登录…', 'Signing in…') : s.tr('登录', 'Sign in'),
            expand: true,
            onPressed: _busy ? null : _signIn,
          ),
        ),
      ],
    );
  }

  Widget _aiSetupStep(BuildContext context) {
    final s = S.of(context);
    final theme = BotSeatTheme.of(context);
    final p = theme.palette;
    const providers = <String>['Anthropic', 'OpenAI', 'DeepSeek', 'Ollama'];
    final Widget status = switch (_aiTest) {
      _AiTest.idle => const SizedBox.shrink(),
      _AiTest.testing => ShellNotice(
          key: const ValueKey<String>('ai-setup-testing'),
          message: s.tr('正在测试 $_aiProvider 连接…', 'Testing $_aiProvider…'),
          icon: BotSeatIcons.hourglass,
        ),
      _AiTest.ok => ShellNotice(
          key: const ValueKey<String>('ai-setup-ok'),
          tone: NoticeTone.success,
          icon: BotSeatIcons.checkCircle,
          message: s.tr('连接成功，机器人已可以使用该模型。', 'Connected — your bots can use this model now.'),
        ),
      _AiTest.failed => ShellNotice(
          key: const ValueKey<String>('ai-setup-failed'),
          tone: NoticeTone.danger,
          message: s.tr('连接失败，请检查 API Key 后重试。', 'Connection failed — check the API key and retry.'),
        ),
    };
    return Column(
      crossAxisAlignment: CrossAxisAlignment.stretch,
      children: <Widget>[
        _StepTitle(
          title: s.tr('配置第一个 AI 模型', 'Set up your first AI model'),
          subtitle: s.tr('机器人需要至少一个可用模型才能工作。你也可以稍后在“设置 › AI 模型”中配置。',
              'Bots need at least one model. You can also do this later in Settings › AI models.'),
        ),
        Padding(
          padding: const EdgeInsets.symmetric(horizontal: BotSeatMetrics.cardInset),
          child: Wrap(
            spacing: 6,
            children: <Widget>[
              for (final provider in providers)
                ChipPill(
                  key: ValueKey<String>('ai-setup-provider-$provider'),
                  label: provider,
                  selected: provider == _aiProvider,
                  onTap: _aiTest == _AiTest.testing ? null : () => setState(() => _aiProvider = provider),
                ),
            ],
          ),
        ),
        ShellTextField(
          controller: _apiKey,
          label: _aiProvider == 'Ollama' ? s.tr('本地地址', 'Local URL') : 'API Key',
          placeholder: _aiProvider == 'Ollama' ? 'http://192.168.1.8:11434' : 'sk-…',
          obscureText: _aiProvider != 'Ollama',
          fieldKey: const ValueKey<String>('ai-setup-key'),
        ),
        status,
        const SizedBox(height: 10),
        Padding(
          padding: const EdgeInsets.symmetric(horizontal: 20),
          child: Row(
            children: <Widget>[
              Expanded(
                child: PrimaryActionPill(
                  key: const ValueKey<String>('ai-setup-skip'),
                  label: s.tr('跳过', 'Skip'),
                  secondary: true,
                  expand: true,
                  onPressed: _aiTest == _AiTest.testing ? null : _finish,
                ),
              ),
              const SizedBox(width: 10),
              Expanded(
                child: switch (_aiTest) {
                  _AiTest.testing => PrimaryActionPill(
                      key: const ValueKey<String>('ai-setup-cancel'),
                      label: s.cancel,
                      secondary: true,
                      expand: true,
                      onPressed: _cancelAiTest,
                    ),
                  _AiTest.ok => PrimaryActionPill(
                      key: const ValueKey<String>('ai-setup-done'),
                      label: s.done,
                      expand: true,
                      onPressed: _finish,
                    ),
                  _AiTest.failed => PrimaryActionPill(
                      key: const ValueKey<String>('ai-setup-retry'),
                      label: s.retry,
                      expand: true,
                      onPressed: _testAi,
                    ),
                  _AiTest.idle => PrimaryActionPill(
                      key: const ValueKey<String>('ai-setup-test'),
                      label: s.tr('测试连接', 'Test connection'),
                      expand: true,
                      onPressed: _testAi,
                    ),
                },
              ),
            ],
          ),
        ),
        Padding(
          padding: const EdgeInsets.fromLTRB(28, 10, 28, 0),
          child: Text(
            s.tr('仅个人空间需要配置；企业空间由 Hub 统一提供模型。', 'Only personal spaces need this; enterprise spaces use Hub models.'),
            style: theme.typography.caption.copyWith(color: p.faint),
            textAlign: TextAlign.center,
          ),
        ),
      ],
    );
  }
}

class _StepDots extends StatelessWidget {
  const _StepDots({required this.index});

  final int index;

  @override
  Widget build(BuildContext context) {
    final p = BotSeatTheme.of(context).palette;
    return Padding(
      padding: const EdgeInsets.only(top: 4, bottom: 8),
      child: Row(
        mainAxisAlignment: MainAxisAlignment.center,
        children: <Widget>[
          for (var i = 0; i < SignInStep.values.length; i++)
            Container(
              width: i == index ? 18 : 6,
              height: 6,
              margin: const EdgeInsets.symmetric(horizontal: 3),
              decoration: BoxDecoration(color: i == index ? p.text : p.faint, borderRadius: BorderRadius.circular(3)),
            ),
        ],
      ),
    );
  }
}

class _StepTitle extends StatelessWidget {
  const _StepTitle({required this.title, required this.subtitle});

  final String title;
  final String subtitle;

  @override
  Widget build(BuildContext context) {
    final theme = BotSeatTheme.of(context);
    return Padding(
      padding: const EdgeInsets.fromLTRB(22, 10, 22, 12),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.start,
        children: <Widget>[
          Text(title, style: theme.typography.largeTitle.copyWith(fontSize: 24)),
          const SizedBox(height: 4),
          Text(subtitle, style: theme.typography.secondary.copyWith(color: theme.palette.text2)),
        ],
      ),
    );
  }
}

/// Square checkbox row ("连接到企业").
class _CheckRow extends StatelessWidget {
  const _CheckRow({super.key, required this.checked, required this.label, required this.onChanged, this.hint});

  final bool checked;
  final String label;
  final String? hint;
  final ValueChanged<bool> onChanged;

  @override
  Widget build(BuildContext context) {
    final theme = BotSeatTheme.of(context);
    final p = theme.palette;
    return Semantics(
      checked: checked,
      label: label,
      child: GestureDetector(
        behavior: HitTestBehavior.opaque,
        onTap: () {
          playHaptic(HapticEffect.selection);
          onChanged(!checked);
        },
        child: Padding(
          padding: const EdgeInsets.symmetric(horizontal: 10, vertical: 10),
          child: Row(
            crossAxisAlignment: CrossAxisAlignment.start,
            children: <Widget>[
              Container(
                width: 22,
                height: 22,
                decoration: BoxDecoration(
                  color: checked ? p.primary : const Color(0x00000000),
                  borderRadius: BorderRadius.circular(6),
                  border: Border.all(color: checked ? p.primary : p.faint, width: 1.5),
                ),
                child: checked ? Icon(BotSeatIcons.check, size: 16, color: p.onPrimary) : null,
              ),
              const SizedBox(width: 10),
              Expanded(
                child: Column(
                  crossAxisAlignment: CrossAxisAlignment.start,
                  children: <Widget>[
                    Text(label, style: theme.typography.rowTitle.copyWith(fontWeight: FontWeight.w500)),
                    if (hint != null) Text(hint!, style: theme.typography.caption),
                  ],
                ),
              ),
            ],
          ),
        ),
      ),
    );
  }
}
