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
  String get marketplace => tr('角色市场', 'Marketplace');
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
}

extension AppStringsContext on BuildContext {
  /// Shorthand: `context.tr('设置', 'Settings')`.
  String tr(String zh, String en) => S.of(this).tr(zh, en);

  S get strings => S.of(this);
}
