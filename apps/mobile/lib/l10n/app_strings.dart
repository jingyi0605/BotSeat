import 'package:flutter/widgets.dart';

/// Supported UI languages.
enum AppLocale {
  zh,
  en;

  Locale get locale => this == AppLocale.zh ? const Locale('zh', 'CN') : const Locale('en', 'US');

  /// Native display name ("简体中文" / "English").
  String get displayName => this == AppLocale.zh ? '简体中文' : 'English';

  static AppLocale fromLocale(Locale? locale) =>
      locale?.languageCode == 'en' ? AppLocale.en : AppLocale.zh;

  static AppLocale fromCode(String? code) => code == 'en' ? AppLocale.en : AppLocale.zh;
}

/// Bilingual text value used by domain models and seed data.
@immutable
class LocalizedText {
  const LocalizedText(this.zh, this.en);

  /// Same text in both languages (names, numbers, file names).
  const LocalizedText.same(String value)
      : zh = value,
        en = value;

  final String zh;
  final String en;

  String resolve(AppLocale locale) => locale == AppLocale.zh ? zh : en;

  @override
  bool operator ==(Object other) => other is LocalizedText && other.zh == zh && other.en == en;

  @override
  int get hashCode => Object.hash(zh, en);

  @override
  String toString() => zh;
}

/// Live-switchable locale. Changing it only rebuilds widgets that read
/// strings — the Navigator, route stack and every `TextEditingController`
/// stay intact because nothing above them is re-keyed.
class AppLocaleController extends ChangeNotifier {
  AppLocaleController([AppLocale initial = AppLocale.zh]) : _locale = initial;

  AppLocale _locale;

  AppLocale get locale => _locale;
  set locale(AppLocale value) {
    if (_locale == value) return;
    _locale = value;
    notifyListeners();
  }

  void toggle() => locale = _locale == AppLocale.zh ? AppLocale.en : AppLocale.zh;
}

/// Publishes the current [AppLocale] to the subtree.
class AppLocaleScope extends InheritedNotifier<AppLocaleController> {
  const AppLocaleScope({super.key, required AppLocaleController controller, required super.child})
      : super(notifier: controller);

  static AppLocaleController? controllerOf(BuildContext context) =>
      context.getInheritedWidgetOfExactType<AppLocaleScope>()?.notifier;

  static AppLocale localeOf(BuildContext context) =>
      context.dependOnInheritedWidgetOfExactType<AppLocaleScope>()?.notifier?.locale ?? AppLocale.zh;
}

/// String lookup for the current locale: `S.of(context).tr('设置', 'Settings')`
/// or one of the shared getters below. Screen-specific strings stay inline
/// next to their widgets via [tr] so the zh / en pair is reviewed together.
class S {
  const S(this.locale);

  final AppLocale locale;

  static S of(BuildContext context) => S(AppLocaleScope.localeOf(context));

  bool get isZh => locale == AppLocale.zh;

  String tr(String zh, String en) => isZh ? zh : en;

  String text(LocalizedText value) => value.resolve(locale);

  // ---- common actions ----
  String get cancel => tr('取消', 'Cancel');
  String get save => tr('保存', 'Save');
  String get done => tr('完成', 'Done');
  String get confirm => tr('确认', 'Confirm');
  String get delete => tr('删除', 'Delete');
  String get edit => tr('编辑', 'Edit');
  String get add => tr('添加', 'Add');
  String get close => tr('关闭', 'Close');
  String get back => tr('返回', 'Back');
  String get more => tr('更多', 'More');
  String get all => tr('全部', 'All');
  String get search => tr('搜索', 'Search');
  String get share => tr('分享', 'Share');
  String get copy => tr('复制', 'Copy');
  String get retry => tr('重试', 'Retry');
  String get submit => tr('提交', 'Submit');
  String get install => tr('安装', 'Install');
  String get open => tr('打开', 'Open');
  String get manage => tr('管理', 'Manage');
  String get unknown => tr('未知', 'Unknown');
  String get readOnly => tr('只读', 'Read-only');
  String get today => tr('今天', 'Today');
  String get yesterday => tr('昨天', 'Yesterday');
  String get tomorrow => tr('明天', 'Tomorrow');

  // ---- navigation ----
  String get directory => tr('机器人', 'Bots');
  String get settings => tr('设置', 'Settings');
  String get outcomes => tr('目标', 'Goals');
  String get calendar => tr('日历', 'Calendar');
  String get library => tr('资料库', 'Library');
  String get plugins => tr('插件', 'Plugins');
  String get routines => tr('定时任务', 'Routines');
  String get memory => tr('记忆', 'Memory');
  String get outbox => tr('消息发件箱', 'Outbox');
  String get account => tr('账户与空间', 'Account & spaces');
  String get pinned => tr('置顶', 'Pinned');
  String get work => tr('工作', 'Work');
  String get life => tr('生活', 'Life');
  String get newConversation => tr('新建会话', 'New conversation');

  // ---- directory / chat ----
  String pendingCount(int n) => tr('$n 项待处理', '$n pending');
  String workingCount(int n) => tr('$n 个正在工作', '$n working');
  String askBot(String name) => tr('询问 $name', 'Ask $name');
  String runningTasks(int n) => tr('正在执行 $n 个任务', 'Running $n tasks');
  String get typing => tr('正在输入…', 'Typing…');
  String get needsMe => tr('需要我处理', 'Needs me');
  String get inProgress => tr('进行中', 'In progress');

  // ---- settings ----
  String get appearanceAndLanguage => tr('外观与语言', 'Appearance & language');
  String get theme => tr('主题', 'Theme');
  String get themeSystem => tr('系统', 'System');
  String get themeLight => tr('浅色', 'Light');
  String get themeDark => tr('深色', 'Dark');
  String get accentColor => tr('强调色', 'Accent color');
  String get displayMode => tr('显示模式', 'Display mode');
  String get displayModeNormal => tr('正常', 'Normal');
  String get displayModeCompact => tr('紧凑', 'Compact');
  String get language => tr('界面语言', 'Language');
  String get hapticFeedback => tr('触感反馈', 'Haptic feedback');
  String get hapticFeedbackHint => tr('重要交互时轻微震动', 'Subtle vibration on key interactions');
  String get reduceGlass => tr('降低透明度与动效', 'Reduce transparency & motion');
  String get reduceGlassHint => tr('液态玻璃改为实色，动画改为淡入', 'Solid panels instead of glass, fades instead of motion');
  String get signOut => tr('退出登录', 'Sign out');
  String get personalSpace => tr('个人空间', 'Personal space');
  String get enterpriseSpace => tr('企业空间', 'Enterprise space');
  String get tokenUsage => tr('Token 用量', 'Token usage');
  String get aiModels => tr('AI 模型', 'AI models');
  String get enterpriseDisconnected =>
      tr('企业连接已断开，相关操作已暂停', 'Enterprise connection lost — actions are paused');

  // ---- status ----
  String get pendingApproval => tr('待批准', 'Approve');
  String get pendingDecision => tr('待决策', 'Decide');
  String get pendingAcceptance => tr('待验收', 'Review');
  String get todo => tr('待办', 'To-do');
  String get overdue => tr('逾期', 'Overdue');

  // ---- parallel tasks & temporary sessions (Spec 023) ----
  String get parallelTasks => tr('并行任务', 'Parallel tasks');
  String get temporarySessions => tr('临时会话', 'Temporary sessions');
  String get temporarySession => tr('临时会话', 'Temporary session');
  String get primaryChat => tr('主私聊', 'Primary chat');
  String get backToPrimaryChat => tr('返回主私聊', 'Back to primary');
  String get newParallelTask => tr('新建并行任务', 'New parallel task');
  String get newTemporarySession => tr('新建临时会话', 'New temporary session');
  String get createTemporarySession => tr('创建临时会话', 'Create temporary session');
  String get composerActivityToggle =>
      tr('展开或收起并行任务与临时会话', 'Toggle parallel tasks and temporary sessions');
  String get clearFinishedTasks => tr('清空已结束任务', 'Delete finished parallel tasks');
  String get deleteTask => tr('删除记录', 'Delete record');
  String taskHistoryToggle(int n) => tr('历史记录 ($n)', 'History ($n)');
  String get bringToChat => tr('带回对话', 'Bring to chat');
  String get broughtToChat => tr('已带回对话', 'Brought to chat');
  String get stopThisTask => tr('停止此任务', 'Stop this task');
  String get goToApproval => tr('前往审批', 'Go to approval');
  String get renameSession => tr('重命名', 'Rename');
  String get closeSession => tr('关闭会话', 'Close session');
  String get reopenSession => tr('重开会话', 'Reopen session');
  String get deleteSession => tr('删除临时会话', 'Delete temporary session');
  String get sessionClosedBadge => tr('已收起', 'Closed');
  String get viewResult => tr('查看', 'View');
  String get queuedLabel => tr('排队中', 'Queued');
  String get consumedLabel => tr('已消费', 'Consumed');
  String get deleteSessionConfirmTitle => tr('删除临时会话？', 'Delete temporary session?');
  String get deleteSessionConfirmMessage => tr(
        '删除后将永久移除该临时会话的聊天记录与上下文，并停止其中仍在运行的任务；机器人的共享长期记忆不受影响。',
        'This permanently deletes this temporary session’s messages and context and stops any tasks running in it. Shared long-term bot memory is preserved.',
      );
  String steerTargetLabel(String title) => tr('补充给 · $title', 'Send to · $title');
  String unreadMessagesCount(int count) => tr('$count 条未读', '$count unread');

  String taskStatusLabel(String status) {
    switch (status) {
      case 'queued':
        return tr('排队中', 'Queued');
      case 'running':
        return tr('进行中', 'Running');
      case 'waiting_approval':
        return tr('待审批', 'Waiting approval');
      case 'completed':
        return tr('已完成', 'Completed');
      case 'failed':
        return tr('失败', 'Failed');
      case 'cancelled':
        return tr('已停止', 'Stopped');
      default:
        return status;
    }
  }
}

extension AppStringsContext on BuildContext {
  /// Shorthand: `context.tr('设置', 'Settings')`.
  String tr(String zh, String en) => S.of(this).tr(zh, en);

  S get strings => S.of(this);
}
