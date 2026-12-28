import 'dart:async';

import 'package:botseat_mobile/design_system/design_system.dart';
import 'package:botseat_mobile/features/settings/shell_kit.dart';
import 'package:botseat_mobile/features/updates/app_update_service.dart';
import 'package:botseat_mobile/l10n/app_strings.dart';
import 'package:botseat_mobile/live/live_backend_service.dart';
import 'package:botseat_mobile/state/app_state.dart';
import 'package:flutter/services.dart';
import 'package:flutter/widgets.dart';


/// SemVer ordering aligned with OutcomeGo's `ServerUpdates.kt` and `version-compatibility.ts`.
class BotSeatSemVer implements Comparable<BotSeatSemVer> {
  const BotSeatSemVer({
    required this.major,
    required this.minor,
    required this.patch,
    required this.prerelease,
    required this.normalized,
  });

  final int major;
  final int minor;
  final int patch;
  final List<String> prerelease;
  final String normalized;

  static final RegExp _pattern = RegExp(
    r'^v?(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)'
    r'(?:-((?:0|[1-9][0-9]*|[0-9]*[A-Za-z-][0-9A-Za-z-]*)'
    r'(?:\.(?:0|[1-9][0-9]*|[0-9]*[A-Za-z-][0-9A-Za-z-]*))*))?'
    r'(?:\+[0-9A-Za-z-]+(?:\.[0-9A-Za-z-]+)*)?$',
  );

  static BotSeatSemVer? parse(String? raw) {
    final trimmed = raw?.trim() ?? '';
    if (trimmed.isEmpty) return null;
    final match = _pattern.firstMatch(trimmed);
    if (match == null) return null;
    final major = int.tryParse(match.group(1) ?? '');
    final minor = int.tryParse(match.group(2) ?? '');
    final patch = int.tryParse(match.group(3) ?? '');
    if (major == null || minor == null || patch == null) return null;
    final preRaw = match.group(4) ?? '';
    final pre = preRaw.isEmpty ? const <String>[] : preRaw.split('.');
    final normalized = pre.isEmpty ? '$major.$minor.$patch' : '$major.$minor.$patch-${pre.join('.')}';
    return BotSeatSemVer(
      major: major,
      minor: minor,
      patch: patch,
      prerelease: pre,
      normalized: normalized,
    );
  }

  @override
  int compareTo(BotSeatSemVer other) {
    if (major != other.major) return major.compareTo(other.major);
    if (minor != other.minor) return minor.compareTo(other.minor);
    if (patch != other.patch) return patch.compareTo(other.patch);
    if (prerelease.isEmpty || other.prerelease.isEmpty) {
      if (prerelease.isEmpty && other.prerelease.isEmpty) return 0;
      return prerelease.isEmpty ? 1 : -1;
    }
    final len = prerelease.length > other.prerelease.length ? prerelease.length : other.prerelease.length;
    for (var i = 0; i < len; i++) {
      if (i >= prerelease.length) return -1;
      if (i >= other.prerelease.length) return 1;
      final left = prerelease[i];
      final right = other.prerelease[i];
      if (left == right) continue;
      final leftNum = int.tryParse(left);
      final rightNum = int.tryParse(right);
      if (leftNum != null && rightNum != null) return leftNum.compareTo(rightNum);
      if (leftNum != null) return -1;
      if (rightNum != null) return 1;
      return left.compareTo(right);
    }
    return 0;
  }
}

enum MobileServerCompatibility { unknown, compatible, recommended, serverRequired, clientRequired }

class MobileServerUpdatePolicy {
  const MobileServerUpdatePolicy({required this.compatibility, this.targetVersion});

  final MobileServerCompatibility compatibility;
  final String? targetVersion;
}

MobileServerUpdatePolicy evaluateMobileServerCompatibility({
  required String clientVersion,
  required String? serverVersion,
  String? minimumClientVersion,
  String? maximumClientVersionExclusive,
}) {
  final client = BotSeatSemVer.parse(clientVersion);
  final server = BotSeatSemVer.parse(serverVersion);
  if (client == null || server == null) {
    return const MobileServerUpdatePolicy(compatibility: MobileServerCompatibility.unknown);
  }
  final minClient = BotSeatSemVer.parse(minimumClientVersion ?? '${server.major}.${server.minor}.0-0');
  final maxClient = BotSeatSemVer.parse(maximumClientVersionExclusive ?? '${server.major}.${server.minor + 1}.0-0');
  final minServer = BotSeatSemVer.parse('${client.major}.${client.minor}.0-0');
  if (minClient == null || maxClient == null || minServer == null) {
    return const MobileServerUpdatePolicy(compatibility: MobileServerCompatibility.unknown);
  }
  final MobileServerCompatibility compat;
  if (client.compareTo(minClient) < 0) {
    compat = MobileServerCompatibility.clientRequired;
  } else if (client.compareTo(maxClient) >= 0 || server.compareTo(minServer) < 0) {
    compat = MobileServerCompatibility.serverRequired;
  } else if (client.compareTo(server) == 0) {
    compat = MobileServerCompatibility.compatible;
  } else {
    compat = MobileServerCompatibility.recommended;
  }
  final target = compat != MobileServerCompatibility.clientRequired && client.compareTo(server) > 0
      ? client.normalized
      : null;
  return MobileServerUpdatePolicy(compatibility: compat, targetVersion: target);
}

String manualServerUpdateCommand(String? targetVersion) {
  final parsed = BotSeatSemVer.parse(targetVersion);
  if (parsed == null) return 'botseat update';
  final suffix = parsed.normalized.contains('-') ? ' --allow-prerelease' : '';
  return 'botseat update --version ${parsed.normalized}$suffix';
}

/// Extract only the locale-matching section (`## English` vs `## 中文`) from bilingual GitHub
/// Release Notes and omit trailing download tables.
String selectLocalizedMobileReleaseNotes(String rawNotes, {required bool isZh}) {
  final normalized = rawNotes.replaceAll('\r\n', '\n').trim();
  if (normalized.isEmpty) return '';

  String clean(List<String> lines) {
    var start = 0;
    var end = lines.length;
    while (start < end && lines[start].trim().isEmpty) {
      start++;
    }
    while (end > start &&
        (lines[end - 1].trim().isEmpty || RegExp(r'^-{3,}$').hasMatch(lines[end - 1].trim()))) {
      end--;
    }
    return lines.sublist(start, end).join('\n').trim();
  }

  String classify(String heading) {
    final lower = heading.trim().toLowerCase();
    if (lower == 'english' || lower == 'en' || lower == 'en-us') return 'en';
    if (lower == '中文' || lower == '简体中文' || lower == '中文更新说明' || lower == 'chinese' || lower == 'zh' || lower == 'zh-cn') {
      return 'zh';
    }
    return 'other';
  }

  final lines = normalized.split('\n');
  var inFence = false;
  String? currentLang;
  var buf = <String>[];
  String? enBody;
  String? zhBody;

  void flush() {
    if (currentLang == 'en' && enBody == null) {
      final c = clean(buf);
      if (c.isNotEmpty) enBody = c;
    } else if (currentLang == 'zh' && zhBody == null) {
      final c = clean(buf);
      if (c.isNotEmpty) zhBody = c;
    }
    buf = <String>[];
  }

  final headingRe = RegExp(r'^##\s+(.+?)\s*#*\s*$');
  for (final line in lines) {
    final trimmed = line.trim();
    if (RegExp(r'^(`{3,}|~{3,})').hasMatch(trimmed)) {
      inFence = !inFence;
      if (currentLang != null) buf.add(line);
      continue;
    }
    if (!inFence) {
      final m = headingRe.firstMatch(trimmed);
      if (m != null) {
        flush();
        currentLang = classify(m.group(1) ?? '');
        continue;
      }
    }
    if (currentLang != null) buf.add(line);
  }
  flush();

  if (isZh) {
    if (zhBody != null) return zhBody!;
    if (enBody != null) return enBody!;
  } else {
    if (enBody != null) return enBody!;
    if (zhBody != null) return zhBody!;
  }
  return normalized;
}

String? parseSha256FromManifest(String sumsText, String assetName) {
  final hexRe = RegExp(r'^[0-9a-fA-F]{64}$');
  for (final line in sumsText.split('\n')) {
    final parts = line.trim().split(RegExp(r'\s+'));
    if (parts.length < 2) continue;
    final hash = parts[0];
    final cleaned = parts[1].replaceFirst(RegExp(r'^\*'), '').replaceFirst(RegExp(r'^\./'), '').split('/').last;
    if (cleaned == assetName && hexRe.hasMatch(hash)) {
      return hash.toLowerCase();
    }
  }
  return null;
}

class MobileServerUpdateMilestone {
  const MobileServerUpdateMilestone({
    required this.step,
    required this.title,
    this.rollingBack = false,
  });

  final int? step;
  final String title;
  final bool rollingBack;

  static List<String> steps({required bool isZh}) =>
      isZh ? const <String>['准备', '下载', '备份', '重启', '验证'] : const <String>['Prepare', 'Download', 'Back up', 'Restart', 'Verify'];
}

MobileServerUpdateMilestone resolveMobileServerUpdateMilestone(
  String? phase,
  String? message, {
  required bool isZh,
}) {
  String pick(String en, String zh) => isZh ? zh : en;
  if (phase == 'rolling-back') {
    return MobileServerUpdateMilestone(
      step: null,
      title: pick('Restoring the previous version', '正在恢复上一个版本'),
      rollingBack: true,
    );
  }
  if (phase == 'updating-cli' &&
      message != null &&
      RegExp(r'^Downloading and verifying BotSeat \S+ command-line tools$').hasMatch(message.trim())) {
    return MobileServerUpdateMilestone(step: 0, title: pick('Preparing command-line tools', '正在准备命令行工具'));
  }
  switch (phase) {
    case 'queued':
    case 'pending':
    case 'checking':
      return MobileServerUpdateMilestone(step: 0, title: pick('Preparing update', '正在准备更新'));
    case 'downloading':
      return MobileServerUpdateMilestone(step: 1, title: pick('Verifying the release', '正在验证发布版本'));
    case 'pulling':
      return MobileServerUpdateMilestone(step: 1, title: pick('Downloading update', '正在下载更新'));
    case 'backing-up':
      return MobileServerUpdateMilestone(step: 2, title: pick('Protecting your data', '正在备份数据'));
    case 'restarting':
      return MobileServerUpdateMilestone(step: 3, title: pick('Restarting services', '正在重启服务'));
    case 'verifying':
      return MobileServerUpdateMilestone(step: 4, title: pick('Checking server health', '正在检查服务健康状态'));
    case 'updating-cli':
      return MobileServerUpdateMilestone(step: 4, title: pick('Finishing up', '即将完成'));
    case 'complete':
      return MobileServerUpdateMilestone(step: 5, title: pick('Update complete', '更新完成'));
    default:
      return MobileServerUpdateMilestone(step: null, title: pick('Update in progress', '正在更新服务端'));
  }
}

String? localizeMobileServerUpdateMessage(String? message, {required bool isZh}) {
  final trimmed = message?.trim() ?? '';
  if (trimmed.isEmpty) return null;
  if (!isZh) return trimmed;
  const exact = <String, String>{
    'Updates this connected server': '用于更新当前连接的服务器',
    'Run botseat start on the server to enable updates from the app.': '请在服务器上运行 botseat start，以启用从应用内更新。',
    'Waiting for the server updater to reconnect…': '正在等待服务器更新器重新连接…',
    'Update requested. Waiting for the server updater…': '已请求更新，正在等待服务器更新器…',
    'Starting the server updater…': '正在启动服务器更新器…',
    'The server updater stopped. Retry the update.': '服务器更新器已停止，请重试更新。',
    'Restarting the server, worker, and computer': '正在重启服务器、worker 和电脑',
    'The update failed; restoring the previous BotSeat configuration': '更新失败；正在恢复之前的 BotSeat 配置',
  };
  if (exact.containsKey(trimmed)) return exact[trimmed];
  final pullMatch = RegExp(r'^Pulling BotSeat (\S+) container images$').firstMatch(trimmed);
  if (pullMatch != null) return '正在拉取 BotSeat ${pullMatch.group(1)} 容器镜像';
  final dlMatch = RegExp(r'^Downloading and verifying BotSeat (\S+)$').firstMatch(trimmed);
  if (dlMatch != null) return '正在下载并校验 BotSeat ${dlMatch.group(1)}';
  final backupMatch = RegExp(r'^Backing up the BotSeat database before (\S+)$').firstMatch(trimmed);
  if (backupMatch != null) return '正在备份更新前的 BotSeat 数据库（${backupMatch.group(1)}）';
  return trimmed;
}

/// OutcomeGo-aligned App & Connected Server Updates sheet for BotSeat Mobile.
class UpdatesSheetBody extends StatefulWidget {
  const UpdatesSheetBody({
    super.key,
    required this.initialServerUpdate,
    required this.onSwitchChannel,
  });

  final Map<String, dynamic>? initialServerUpdate;
  final Future<void> Function(String channel) onSwitchChannel;

  @override
  State<UpdatesSheetBody> createState() => _UpdatesSheetBodyState();
}

class _UpdatesSheetBodyState extends State<UpdatesSheetBody> {
  Map<String, dynamic>? _serverUpdate;
  Map<String, dynamic>? _serverVersionInfo;
  List<Map<String, dynamic>> _busyBots = const <Map<String, dynamic>>[];
  bool _serverChecking = false;
  bool _serverStarting = false;
  bool _channelSaving = false;
  String? _stoppingBotId;
  String? _serverError;
  DateTime? _updateStartedAt;
  Timer? _pollTimer;
  Timer? _elapsedTimer;
  Duration? _pollInterval;
  bool _serverLoaded = false;
  int _elapsedSeconds = 0;

  bool _notesExpanded = false;
  bool _stagesExpanded = false;
  bool _aboutExpanded = false;
  bool _copiedCommand = false;

  MobileAppUpdateService? _appUpdates;

  bool get _isServerUpdating {
    final status = _serverUpdate?['status']?.toString();
    final reqStatus = (_serverUpdate?['request'] as Map?)?['status']?.toString();
    return status == 'updating' || reqStatus == 'queued' || reqStatus == 'running';
  }

  @override
  void initState() {
    super.initState();
    _serverUpdate = widget.initialServerUpdate;
    WidgetsBinding.instance.addPostFrameCallback((_) {
      unawaited(_refreshServer());
    });
  }

  @override
  void dispose() {
    _pollTimer?.cancel();
    _elapsedTimer?.cancel();
    _appUpdates?.removeListener(_onAppUpdateChanged);
    super.dispose();
  }

  @override
  void didChangeDependencies() {
    super.didChangeDependencies();
    final next = AppScope.read(context).appUpdates;
    if (!identical(next, _appUpdates)) {
      _appUpdates?.removeListener(_onAppUpdateChanged);
      _appUpdates = next..addListener(_onAppUpdateChanged);
    }
  }

  void _onAppUpdateChanged() {
    if (mounted) setState(() {});
  }

  /// Polls the server while the sheet is open: every 2s while an update is pending or
  /// running (or nothing is known yet), every 60s otherwise (OutcomeGo `UpdatesScreen`).
  void _syncPolling() {
    if (!mounted) return;
    final controller = AppScope.read(context);
    final policy = _policyFor(controller);
    final fast = _isServerUpdating || policy.targetVersion != null || !_serverLoaded;
    final interval = Duration(seconds: fast ? 2 : 60);
    if (_pollInterval != interval) {
      _pollTimer?.cancel();
      _pollInterval = interval;
      _pollTimer = Timer.periodic(interval, (_) => unawaited(_refreshServer()));
    }
    if (_isServerUpdating) {
      _updateStartedAt ??= DateTime.now();
      _elapsedTimer ??= Timer.periodic(const Duration(seconds: 1), (_) {
        if (!mounted || _updateStartedAt == null) return;
        setState(() {
          _elapsedSeconds = DateTime.now().difference(_updateStartedAt!).inSeconds;
        });
      });
    } else {
      _elapsedTimer?.cancel();
      _elapsedTimer = null;
      _updateStartedAt = null;
      _elapsedSeconds = 0;
    }
  }

  String get _serverVersion {
    final controller = AppScope.read(context);
    return (_serverVersionInfo?['releaseVersion'] ??
            _serverUpdate?['currentVersion'] ??
            controller.settings.serverVersion)
        .toString();
  }

  MobileServerUpdatePolicy _policyFor(AppController controller) => evaluateMobileServerCompatibility(
        clientVersion: normalizeInstalledVersion(controller.settings.appVersion) ?? '',
        serverVersion: _serverVersion,
        minimumClientVersion: _serverVersionInfo?['minimumClientVersion']?.toString(),
        maximumClientVersionExclusive: _serverVersionInfo?['maximumClientVersionExclusive']?.toString(),
      );

  void _checkAppUpdate(String channel) {
    setState(() => _notesExpanded = false);
    unawaited(AppScope.read(context).appUpdates.check(channel: channel));
  }

  Future<void> _refreshServer() async {
    if (!mounted || _serverChecking) return;
    final controller = AppScope.read(context);
    final live = LiveBackendService.maybeOf(controller);
    if (!controller.isLive || live == null) {
      _syncPolling();
      return;
    }
    setState(() => _serverChecking = true);
    try {
      final results = await Future.wait<dynamic>(<Future<dynamic>>[
        live.fetchSystemVersion(),
        live.fetchSystemUpdate(),
        live.fetchBusyBots(),
      ]);
      if (!mounted) return;
      setState(() {
        if (results[0] is Map<String, dynamic>) {
          _serverVersionInfo = results[0] as Map<String, dynamic>;
        }
        if (results[1] is Map<String, dynamic>) {
          _serverUpdate = results[1] as Map<String, dynamic>;
        }
        if (results[2] is List<Map<String, dynamic>>) {
          _busyBots = results[2] as List<Map<String, dynamic>>;
        }
        _serverLoaded = _serverVersionInfo != null || _serverUpdate != null;
        _serverError = null;
      });
    } catch (err) {
      if (mounted) setState(() => _serverError = '$err');
    } finally {
      if (mounted) setState(() => _serverChecking = false);
    }
    _syncPolling();
  }

  Future<void> _switchChannel(String channel) async {
    final appUpdates = AppScope.read(context).appUpdates;
    setState(() => _channelSaving = true);
    // Drop the previous channel's result and last-check time, then check right away.
    appUpdates.resetForChannelChange();
    try {
      await widget.onSwitchChannel(channel);
    } finally {
      if (mounted) setState(() => _channelSaving = false);
    }
    if (!mounted) return;
    unawaited(appUpdates.check(channel: channel));
    unawaited(_refreshServer());
  }

  Future<void> _confirmAndTriggerServerUpdate({
    required String host,
    required String target,
    required bool isZh,
  }) async {
    final s = S.of(context);
    final confirmed = await showShellConfirmSheet(
      context,
      title: s.tr('确认更新服务端？', 'Update your server?'),
      message: s.tr(
        '将 $host 更新至 $target？服务端和云端电脑将短暂重启，你的文件和登录状态将保持不变。',
        'Install $target on $host? Your server and bot computer will restart briefly. Your files and sign-ins stay in place.',
      ),
      confirmLabel: s.tr('更新服务端', 'Update server'),
      cancelLabel: s.tr('暂不', 'Not now'),
      destructive: false,
    );
    if (!confirmed || !mounted) return;

    final controller = AppScope.read(context);
    final live = LiveBackendService.maybeOf(controller);
    if (live == null) return;
    setState(() {
      _serverStarting = true;
      _serverError = null;
    });
    try {
      final latestBusy = await live.fetchBusyBots();
      if (latestBusy.isNotEmpty) {
        if (mounted) setState(() => _busyBots = latestBusy);
        return;
      }
      final next = await live.triggerSystemUpdate(targetVersion: target);
      if (mounted) {
        setState(() {
          if (next != null) _serverUpdate = next;
          _updateStartedAt = DateTime.now();
          _elapsedSeconds = 0;
        });
        _syncPolling();
      }
    } catch (err) {
      if (mounted) {
        setState(() {
          _serverError = localizeMobileServerUpdateMessage('$err', isZh: isZh) ?? '$err';
        });
      }
    } finally {
      if (mounted) setState(() => _serverStarting = false);
    }
  }

  Future<void> _confirmAndStopBot(Map<String, dynamic> bot) async {
    final s = S.of(context);
    final botId = (bot['botId'] ?? bot['id'] ?? '').toString();
    final name = (bot['name'] ?? 'Bot').toString();
    if (botId.isEmpty) return;

    final confirmed = await showShellConfirmSheet(
      context,
      title: s.tr('停止 $name？', 'Stop $name?'),
      message: s.tr(
        '停止 $name 将中断其当前任务，以便开始更新服务端。',
        'Stopping $name cancels its current work so the server update can start.',
      ),
      confirmLabel: s.tr('停止', 'Stop'),
      destructive: true,
    );
    if (!confirmed || !mounted) return;

    final controller = AppScope.read(context);
    final live = LiveBackendService.maybeOf(controller);
    if (live == null) return;
    setState(() => _stoppingBotId = botId);
    try {
      await live.stopBot(botId);
      await _refreshServer();
    } catch (err) {
      if (mounted) setState(() => _serverError = '$err');
    } finally {
      if (mounted) setState(() => _stoppingBotId = null);
    }
  }

  Widget _sectionRow(BuildContext context, {required List<Widget> children}) {
    return Padding(
      padding: const EdgeInsets.fromLTRB(16, 12, 16, 14),
      child: Column(crossAxisAlignment: CrossAxisAlignment.start, children: children),
    );
  }

  Widget _progressBar(BotSeatThemeData theme, double fraction) {
    final p = theme.palette;
    return ClipRRect(
      borderRadius: BorderRadius.circular(999),
      child: Container(
        key: const ValueKey<String>('updates-progress-bar'),
        height: 4,
        color: p.separator,
        alignment: Alignment.centerLeft,
        child: FractionallySizedBox(
          widthFactor: fraction.clamp(0.0, 1.0),
          child: Container(color: p.link),
        ),
      ),
    );
  }

  /// Android app update row copy, state by state (OutcomeGo `AndroidUpdateRow`).
  (String, String, String, VoidCallback?) _appRow(
    S s,
    MobileAppUpdateService appUpdates,
    String channel,
    String currentVersion,
  ) {
    final version = appUpdates.release?.version ?? '';
    void check() => _checkAppUpdate(channel);
    return switch (appUpdates.phase) {
      AppUpdatePhase.idle => (
          s.tr('应用更新', 'Android updates'),
          s.tr('检查 GitHub 上是否有已签名更新。', 'Check GitHub for a signed update.'),
          s.tr('检查更新', 'Check for updates'),
          check,
        ),
      AppUpdatePhase.checking => (
          s.tr('正在检查更新', 'Checking for updates'),
          s.tr('正在验证 GitHub 已签名发布清单。', 'Verifying the signed GitHub release manifest.'),
          s.tr('检查中…', 'Checking…'),
          null,
        ),
      AppUpdatePhase.available => (
          s.tr('有可用更新', 'Update available'),
          s.tr('BotSeat $version 已准备下载。', 'BotSeat $version is ready to download.'),
          s.tr('下载', 'Download'),
          () => unawaited(appUpdates.download()),
        ),
      AppUpdatePhase.downloading => (
          s.tr('正在下载更新', 'Downloading update'),
          s.tr('APK 会在安装前完成验证。', 'The APK is verified before it can be installed.'),
          appUpdates.downloadPercent != null ? '${appUpdates.downloadPercent}%' : s.tr('下载中…', 'Downloading…'),
          null,
        ),
      AppUpdatePhase.ready => (
          s.tr('更新已准备好', 'Update ready'),
          s.tr('安装 BotSeat $version。', 'Install BotSeat $version.'),
          s.tr('安装', 'Install'),
          () => unawaited(appUpdates.install()),
        ),
      AppUpdatePhase.needsInstallPermission => (
          s.tr('允许安装 APK', 'Allow APK installs'),
          s.tr('允许 BotSeat 安装应用，然后再次点击安装。', 'Allow installs from BotSeat, then tap Install again.'),
          s.tr('允许安装', 'Allow installs'),
          () => unawaited(appUpdates.install()),
        ),
      AppUpdatePhase.installing => (
          s.tr('正在安装更新', 'Installing update'),
          s.tr('Android 将在系统安装器中完成安装。', 'Android will finish the installation in its system installer.'),
          s.tr('安装中…', 'Installing…'),
          null,
        ),
      AppUpdatePhase.upToDate => (
          s.tr('已是最新版本', "You're up to date"),
          s.tr('当前版本 $currentVersion。', 'Installed version $currentVersion.'),
          s.tr('再次检查', 'Check again'),
          check,
        ),
      AppUpdatePhase.noRelease => (
          s.tr('暂无可用版本', 'No release available'),
          s.tr('此通道暂未发布 Android 版本。', 'No Android release is available for this channel yet.'),
          s.tr('再次检查', 'Check again'),
          check,
        ),
      AppUpdatePhase.error => (
          s.tr('更新检查失败', 'Update check failed'),
          appUpdates.error ?? s.tr('请检查网络连接后重试。', 'Check your connection and retry.'),
          s.tr('重试', 'Retry'),
          check,
        ),
    };
  }

  @override
  Widget build(BuildContext context) {
    final controller = AppScope.of(context);
    final settings = controller.settings;
    final appUpdates = controller.appUpdates;
    final s = S.of(context);
    final isZh = s.isZh;
    final theme = BotSeatTheme.of(context);
    final p = theme.palette;

    final serverUrl = controller.activeSpace?.serverUrl ?? '';
    final host = displayHost(serverUrl);
    final live = controller.isLive;
    final currentApp = normalizeInstalledVersion(settings.appVersion) ?? settings.appVersion;
    final serverVersion = _serverVersion;
    final policy = _policyFor(controller);
    final updating = _isServerUpdating || _serverStarting;
    final targetVersion = updating
        ? (_serverUpdate?['targetVersion']?.toString() ?? policy.targetVersion)
        : policy.targetVersion;
    final updaterAvailable = _serverUpdate?['updaterAvailable'] == true || _serverUpdate?['agentAvailable'] == true;
    final activePhase = (_serverUpdate?['phase'] ?? (_serverUpdate?['request'] as Map?)?['phase'])?.toString();
    final rawMsg = (_serverUpdate?['message'] ?? (_serverUpdate?['request'] as Map?)?['message'])?.toString();
    final localizedMsg = localizeMobileServerUpdateMessage(rawMsg, isZh: isZh);
    final milestone = resolveMobileServerUpdateMilestone(_serverStarting ? 'checking' : activePhase, rawMsg, isZh: isZh);
    final effectiveChannel = _serverVersionInfo?['updateChannel']?.toString() ?? settings.updateChannel;
    final manualCmd = manualServerUpdateCommand(targetVersion);
    final serverStatusError =
        _serverUpdate?['status']?.toString() == 'error' ? (localizedMsg ?? rawMsg) : null;
    final serverErrorText = updating ? null : (_serverError ?? serverStatusError);
    final loading = live && !_serverLoaded && _serverChecking;
    final healthy = !loading &&
        !updating &&
        policy.compatibility == MobileServerCompatibility.compatible &&
        serverErrorText == null;
    final canUpdate = !_serverChecking && !updating && _busyBots.isEmpty && targetVersion != null && updaterAvailable;

    final (String appTitle, String appSubtitle, String appBtn, VoidCallback? appAction) =
        _appRow(s, appUpdates, effectiveChannel, currentApp);

    final localizedNotes = appUpdates.release?.notes != null
        ? selectLocalizedMobileReleaseNotes(appUpdates.release!.notes!, isZh: isZh)
        : '';

    final statusCopy = switch (policy.compatibility) {
      MobileServerCompatibility.unknown =>
        s.tr('无法验证服务端版本，请重新检查更新。', 'Could not verify the server version. Check for updates again.'),
      MobileServerCompatibility.clientRequired =>
        s.tr('请先更新 Android 应用以匹配此服务端版本。', 'Update the Android app first to match this server.'),
      MobileServerCompatibility.serverRequired =>
        s.tr('需要更新服务端以兼容当前 Android 应用。', 'Update the server to support this Android app.'),
      MobileServerCompatibility.recommended => targetVersion == null
          ? s.tr('当前服务端版本高于已安装的 Android 应用。', 'This server is newer than the installed Android app.')
          : s.tr('服务端和云端电脑将短暂重启，文件和登录状态保持不变。', 'Your server and bot computer will restart briefly.'),
      MobileServerCompatibility.compatible =>
        s.tr('服务端版本与当前 Android 应用 ($currentApp) 一致。', 'Your server matches Android app $currentApp.'),
    };
    final statusColor = policy.compatibility == MobileServerCompatibility.serverRequired ||
            policy.compatibility == MobileServerCompatibility.clientRequired
        ? p.warn
        : p.text2;

    return ShellSheetBody(
      title: s.tr('更新', 'Updates'),
      subtitle: s.tr('应用与服务端版本', 'App and server versions'),
      children: <Widget>[
        if (serverErrorText != null && live)
          Padding(
            padding: const EdgeInsets.only(bottom: 10),
            child: ShellNotice(
              tone: NoticeTone.danger,
              title: s.tr('服务端更新异常', 'Server update issue'),
              message: serverErrorText,
              action: InlineCapsuleButton(
                label: s.tr('重试', 'Retry'),
                onPressed: () => unawaited(_refreshServer()),
              ),
            ),
          ),

        // 1. Android app section.
        GroupedSection(
          header: s.tr('Android 应用', 'Android app'),
          children: <Widget>[
            GroupedRow(
              title: s.tr('当前版本', 'Current version'),
              subtitle: s.tr('当前已安装的 BotSeat Android 应用', 'Installed BotSeat Android app'),
              value: currentApp.isEmpty ? '—' : currentApp,
            ),
            GroupedRow(
              title: appTitle,
              subtitle: appSubtitle,
              trailing: Column(
                crossAxisAlignment: CrossAxisAlignment.end,
                mainAxisSize: MainAxisSize.min,
                children: <Widget>[
                  if (appUpdates.phase == AppUpdatePhase.downloading)
                    SizedBox(width: 96, child: _progressBar(theme, (appUpdates.downloadPercent ?? 0) / 100)),
                  InlineCapsuleButton(label: appBtn, onPressed: appAction),
                ],
              ),
            ),
            if (localizedNotes.isNotEmpty &&
                (appUpdates.phase == AppUpdatePhase.available ||
                    appUpdates.phase == AppUpdatePhase.downloading ||
                    appUpdates.phase == AppUpdatePhase.ready ||
                    appUpdates.phase == AppUpdatePhase.needsInstallPermission))
              GestureDetector(
                key: const ValueKey<String>('mobile-release-notes-toggle'),
                behavior: HitTestBehavior.opaque,
                onTap: () => setState(() => _notesExpanded = !_notesExpanded),
                child: Padding(
                  padding: const EdgeInsets.fromLTRB(16, 12, 16, 12),
                  child: Column(
                    crossAxisAlignment: CrossAxisAlignment.start,
                    children: <Widget>[
                      Row(
                        children: <Widget>[
                          Expanded(
                            child: Text(
                              s.tr('查看更新内容', 'View release notes'),
                              style: theme.typography.secondary.copyWith(color: p.text2),
                            ),
                          ),
                          Icon(
                            _notesExpanded ? BotSeatIcons.chevronDown : BotSeatIcons.chevronRight,
                            size: 16,
                            color: p.text2,
                          ),
                        ],
                      ),
                      if (_notesExpanded) ...<Widget>[
                        const SizedBox(height: 8),
                        Text(
                          localizedNotes,
                          style: theme.typography.secondary.copyWith(color: p.text, height: 1.45),
                        ),
                      ],
                    ],
                  ),
                ),
              ),
          ],
        ),

        if (live) ...<Widget>[
          const SizedBox(height: 14),

          // 2. Connected server section.
          GroupedSection(
            header: s.tr('已连接服务端', 'Connected server'),
            children: <Widget>[
              GroupedRow(
                title: s.tr('BotSeat 服务端', 'BotSeat server'),
                subtitle: host,
              ),
              GroupedRow(
                title: s.tr('版本', 'Version'),
                value: targetVersion != null && targetVersion != serverVersion
                    ? '$serverVersion → $targetVersion'
                    : serverVersion,
              ),
              if (loading)
                _sectionRow(
                  context,
                  children: <Widget>[
                    Text(
                      s.tr('正在检查服务端版本…', 'Checking your server…'),
                      style: theme.typography.secondary.copyWith(color: p.text2),
                    ),
                  ],
                )
              else if (updating)
                _buildProgress(context, theme, s, milestone, localizedMsg)
              else
                _sectionRow(
                  context,
                  children: <Widget>[
                    if (healthy) ...<Widget>[
                      Row(
                        children: <Widget>[
                          Icon(BotSeatIcons.checkCircle, size: 16, color: p.ok),
                          const SizedBox(width: 8),
                          Text(
                            s.tr('服务端已是最新版本', "You're up to date"),
                            style: theme.typography.secondary.copyWith(color: p.ok, fontWeight: uiWeight(FontWeight.w600)),
                          ),
                        ],
                      ),
                      const SizedBox(height: 8),
                    ],
                    Text(statusCopy, style: theme.typography.secondary.copyWith(color: statusColor)),
                    if (targetVersion != null) ...<Widget>[
                      if (_busyBots.isNotEmpty) ...<Widget>[
                        const SizedBox(height: 10),
                        Text(
                          s.tr(
                            '正在等待 ${_busyBots.map((b) => b['name'] ?? 'Bot').join('、')} 完成当前任务，所有 Bot 空闲后即可更新。',
                            'Waiting for ${_busyBots.map((b) => b['name'] ?? 'Bot').join(', ')}. The update is available when every bot is done.',
                          ),
                          style: theme.typography.secondary.copyWith(color: p.text2),
                        ),
                        const SizedBox(height: 8),
                        PrimaryActionPill(
                          key: const ValueKey<String>('updates-stop-bot'),
                          label: _stoppingBotId == (_busyBots.first['botId'] ?? _busyBots.first['id'])?.toString()
                              ? s.tr('正在停止 ${_busyBots.first['name'] ?? 'Bot'}…', 'Stopping ${_busyBots.first['name'] ?? 'Bot'}…')
                              : s.tr('停止 ${_busyBots.first['name'] ?? 'Bot'}', 'Stop ${_busyBots.first['name'] ?? 'Bot'}'),
                          secondary: true,
                          expand: true,
                          onPressed: _stoppingBotId != null ? null : () => unawaited(_confirmAndStopBot(_busyBots.first)),
                        ),
                      ],
                      const SizedBox(height: 10),
                      if (updaterAvailable)
                        PrimaryActionPill(
                          key: const ValueKey<String>('updates-server-update'),
                          label: _serverStarting ? s.tr('正在更新…', 'Updating…') : s.tr('更新到 $targetVersion', 'Update to $targetVersion'),
                          expand: true,
                          onPressed: canUpdate && !_serverStarting
                              ? () => unawaited(_confirmAndTriggerServerUpdate(host: host, target: targetVersion, isZh: isZh))
                              : null,
                        )
                      else
                        Container(
                          key: const ValueKey<String>('updates-manual-command'),
                          padding: const EdgeInsets.all(12),
                          decoration: BoxDecoration(
                            color: p.surface,
                            borderRadius: BorderRadius.circular(12),
                            border: Border.all(color: p.separator, width: 0.75),
                          ),
                          child: Column(
                            crossAxisAlignment: CrossAxisAlignment.start,
                            children: <Widget>[
                              Text(
                                s.tr('服务端更新代理未运行，请在服务端执行一次以下命令：',
                                    'Server updater is not running. Run this command once on the server:'),
                                style: theme.typography.secondary.copyWith(color: p.text2),
                              ),
                              const SizedBox(height: 8),
                              Row(
                                children: <Widget>[
                                  Expanded(child: Text(manualCmd, style: theme.typography.mono.copyWith(fontSize: 12, color: p.text))),
                                  InlineCapsuleButton(
                                    label: _copiedCommand ? s.tr('已复制', 'Copied') : s.tr('复制', 'Copy'),
                                    outlined: true,
                                    onPressed: () {
                                      Clipboard.setData(ClipboardData(text: manualCmd));
                                      setState(() => _copiedCommand = true);
                                      Future<void>.delayed(const Duration(seconds: 2), () {
                                        if (mounted) setState(() => _copiedCommand = false);
                                      });
                                    },
                                  ),
                                ],
                              ),
                            ],
                          ),
                        ),
                    ] else if (policy.compatibility == MobileServerCompatibility.unknown) ...<Widget>[
                      const SizedBox(height: 10),
                      PrimaryActionPill(
                        key: const ValueKey<String>('updates-server-check-again'),
                        label: s.tr('重新检查', 'Check again'),
                        expand: true,
                        onPressed: _serverChecking ? null : () => unawaited(_refreshServer()),
                      ),
                    ],
                  ],
                ),
            ],
          ),
        ],

        const SizedBox(height: 14),

        // 3. Update channel & About server updates.
        GroupedSection(
          header: s.tr('更新通道', 'Update channel'),
          children: <Widget>[
            GroupedRow(
              title: s.tr('更新通道', 'Update channel'),
              subtitle: effectiveChannel == 'beta'
                  ? s.tr('应用与服务端均接收 Beta 预发布版和稳定更新。', 'Receive beta pre-releases and stable updates for app and server.')
                  : s.tr('应用与服务端仅接收稳定版更新。', 'Only receive stable releases for app and server.'),
              trailing: SizedBox(
                width: 152,
                child: GlassSegmentedControl<String>(
                  key: const ValueKey<String>('updates-channel-seg'),
                  selected: effectiveChannel,
                  segments: <GlassSegment<String>>[
                    GlassSegment<String>(value: 'stable', label: s.tr('稳定版', 'Stable')),
                    GlassSegment<String>(value: 'beta', label: s.tr('开发版', 'Beta')),
                  ],
                  onChanged: (v) {
                    if (!_channelSaving && !_isServerUpdating && v != effectiveChannel) {
                      unawaited(_switchChannel(v));
                    }
                  },
                ),
              ),
            ),
            if (live)
              GestureDetector(
                behavior: HitTestBehavior.opaque,
                onTap: () => setState(() => _aboutExpanded = !_aboutExpanded),
                child: Padding(
                  padding: const EdgeInsets.fromLTRB(16, 12, 16, 12),
                  child: Column(
                    crossAxisAlignment: CrossAxisAlignment.start,
                    children: <Widget>[
                      Row(
                        mainAxisAlignment: MainAxisAlignment.spaceBetween,
                        children: <Widget>[
                          Text(s.tr('关于服务端更新', 'About server updates'), style: theme.typography.rowTitle),
                          Icon(
                            _aboutExpanded ? BotSeatIcons.chevronDown : BotSeatIcons.chevronRight,
                            size: 16,
                            color: p.text2,
                          ),
                        ],
                      ),
                      if (_aboutExpanded) ...<Widget>[
                        const SizedBox(height: 6),
                        Text(
                          s.tr(
                            '服务端与云端电脑将同步更新。文件、已安装软件和浏览器登录状态均会保留，重启期间打开的浏览器标签页会关闭。',
                            'Your server and bot computer update together. Files, installed software and browser sign-ins stay in place. Open browser tabs close during the restart.',
                          ),
                          style: theme.typography.secondary.copyWith(color: p.text2),
                        ),
                      ],
                    ],
                  ),
                ),
              ),
          ],
        ),
      ],
    );
  }

  Widget _buildProgress(
    BuildContext context,
    BotSeatThemeData theme,
    S s,
    MobileServerUpdateMilestone milestone,
    String? localizedMsg,
  ) {
    final p = theme.palette;
    final isZh = s.isZh;
    final step = milestone.step;
    final stepNumber = step == null ? null : (step + 1).clamp(1, 5);
    return Padding(
      padding: const EdgeInsets.fromLTRB(16, 12, 16, 14),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.start,
        children: <Widget>[
          Text(milestone.title, style: theme.typography.rowTitle),
          if (localizedMsg != null && localizedMsg != milestone.title) ...<Widget>[
            const SizedBox(height: 3),
            Text(localizedMsg, style: theme.typography.secondary.copyWith(color: p.text2)),
          ],
          if (milestone.rollingBack) ...<Widget>[
            const SizedBox(height: 6),
            Text(
              s.tr('正在安全恢复', 'Recovering safely'),
              style: theme.typography.secondary.copyWith(color: p.warn, fontWeight: uiWeight(FontWeight.w600)),
            ),
          ],
          if (step != null) ...<Widget>[
            const SizedBox(height: 10),
            _progressBar(theme, step.clamp(0, 5) / 5),
            const SizedBox(height: 6),
            Row(
              mainAxisAlignment: MainAxisAlignment.spaceBetween,
              children: <Widget>[
                Text(
                  s.tr('第 $stepNumber / 5 步', 'Step $stepNumber of 5'),
                  style: theme.typography.secondary.copyWith(fontSize: 11, color: p.text2),
                ),
                Text(
                  '${_elapsedSeconds ~/ 60}:${(_elapsedSeconds % 60).toString().padLeft(2, '0')}',
                  style: theme.typography.mono.copyWith(fontSize: 11, color: p.text2),
                ),
              ],
            ),
          ],
          if (!milestone.rollingBack && step != null) ...<Widget>[
            const SizedBox(height: 10),
            GestureDetector(
              behavior: HitTestBehavior.opaque,
              onTap: () => setState(() => _stagesExpanded = !_stagesExpanded),
              child: Row(
                mainAxisAlignment: MainAxisAlignment.spaceBetween,
                children: <Widget>[
                  Text(s.tr('更新阶段详情', 'Update stages'), style: theme.typography.secondary.copyWith(color: p.text2)),
                  Icon(
                    _stagesExpanded ? BotSeatIcons.chevronDown : BotSeatIcons.chevronRight,
                    size: 16,
                    color: p.text2,
                  ),
                ],
              ),
            ),
            if (_stagesExpanded) ...<Widget>[
              const SizedBox(height: 8),
              for (var i = 0; i < MobileServerUpdateMilestone.steps(isZh: isZh).length; i++)
                Padding(
                  padding: const EdgeInsets.symmetric(vertical: 3),
                  child: Row(
                    children: <Widget>[
                      Icon(
                        i < step ? BotSeatIcons.checkCircle : BotSeatIcons.circle,
                        size: 15,
                        color: i < step ? p.ok : (i == step ? p.link : p.text2),
                      ),
                      const SizedBox(width: 8),
                      Expanded(
                        child: Text(
                          MobileServerUpdateMilestone.steps(isZh: isZh)[i],
                          style: theme.typography.secondary.copyWith(color: i <= step ? p.text : p.text2),
                        ),
                      ),
                      if (i < step)
                        Text(
                          s.tr('已完成', 'Done'),
                          style: theme.typography.secondary.copyWith(fontSize: 11, color: p.text2),
                        ),
                    ],
                  ),
                ),
            ],
          ],
          const SizedBox(height: 8),
          Text(
            _serverUpdate?['safeToCloseDesktop'] == true
                ? s.tr('你可以离开此页面，更新将在后台继续执行。', 'You can leave this screen. The update will keep going.')
                : s.tr('更新启动中，请稍候。', 'Keep this screen open while the update starts.'),
            style: theme.typography.secondary.copyWith(fontSize: 12, color: p.text2),
          ),
        ],
      ),
    );
  }
}
