import 'dart:async';

import 'package:flutter/widgets.dart';

import '../../l10n/app_strings.dart';
import '../../state/models.dart';

/// Per-channel composer draft (text + quoted reply). Secret values from the
/// `process-secrets` card are NEVER written here.
@immutable
class ChatDraft {
  const ChatDraft({this.text = '', this.quote});

  final String text;
  final QuotedReply? quote;

  bool get isEmpty => text.isEmpty && quote == null;
}

/// In-memory draft store keyed by channel id. Step 5 mirrors it into the
/// Rust Core encrypted `drafts` table through the FFI.
class ChatDraftStore extends ChangeNotifier {
  ChatDraftStore();

  /// Process-wide default store used when a screen is not given one.
  static final ChatDraftStore instance = ChatDraftStore();

  final Map<String, ChatDraft> _drafts = <String, ChatDraft>{};

  ChatDraft read(String channelId) => _drafts[channelId] ?? const ChatDraft();

  void save(String channelId, ChatDraft draft) {
    if (draft.isEmpty) {
      if (_drafts.remove(channelId) != null) notifyListeners();
      return;
    }
    _drafts[channelId] = draft;
    notifyListeners();
  }

  void clear(String channelId) => save(channelId, const ChatDraft());

  /// Every persisted text (tests assert secrets never land here).
  Iterable<String> get debugAllTexts sync* {
    for (final d in _drafts.values) {
      yield d.text;
      final q = d.quote;
      if (q != null) yield q.excerpt;
    }
  }
}

/// Minimal structured client log. Card submissions only record field NAMES /
/// counts, never values (process-secrets requirement).
class ChatEventLog {
  ChatEventLog({this.capacity = 200});

  static final ChatEventLog instance = ChatEventLog();

  final int capacity;
  final List<String> _lines = <String>[];

  List<String> get lines => List<String>.unmodifiable(_lines);

  void record(String line) {
    _lines.add(line);
    if (_lines.length > capacity) _lines.removeAt(0);
  }

  void clear() => _lines.clear();
}

/// Quoted message shown above the composer and on the sent bubble.
@immutable
class QuotedReply {
  const QuotedReply({required this.messageId, required this.author, required this.excerpt});

  final String messageId;
  final String author;
  final String excerpt;
}

enum ComposerAttachmentKind { photo, file, camera, cloud, voice }

/// Pending attachment chip in the composer.
@immutable
class ComposerAttachment {
  const ComposerAttachment({
    required this.id,
    required this.name,
    required this.kind,
    this.sizeLabel,
    this.source,
  });

  final String id;
  final String name;
  final ComposerAttachmentKind kind;
  final String? sizeLabel;

  /// Cloud drive / plugin name for `Spec 017` imports.
  final String? source;
}

/// What the composer hands to the screen when the user taps send.
@immutable
class ComposerSubmission {
  const ComposerSubmission({required this.text, this.quote, this.attachments = const <ComposerAttachment>[]});

  final String text;
  final QuotedReply? quote;
  final List<ComposerAttachment> attachments;
}

/// Native capture / picker hooks. Defaults are simulated so previews and
/// widget tests run without platform channels; Step 5 injects the real
/// `image_picker` / camera / speech bridges.
@immutable
class ChatMediaHooks {
  const ChatMediaHooks({
    this.pickPhotos,
    this.pickFiles,
    this.capturePhoto,
    this.transcribe,
  });

  final Future<List<ComposerAttachment>> Function()? pickPhotos;
  final Future<List<ComposerAttachment>> Function()? pickFiles;
  final Future<ComposerAttachment?> Function()? capturePhoto;
  final Future<String> Function(Duration recorded)? transcribe;

  static const ChatMediaHooks simulated = ChatMediaHooks();

  static int _seq = 0;
  static String nextId(String prefix) => '$prefix-${DateTime.now().microsecondsSinceEpoch}-${_seq++}';

  Future<List<ComposerAttachment>> photos() async {
    final hook = pickPhotos;
    if (hook != null) return hook();
    return <ComposerAttachment>[
      ComposerAttachment(id: nextId('photo'), name: 'IMG_2041.HEIC', kind: ComposerAttachmentKind.photo, sizeLabel: '2.4 MB'),
    ];
  }

  Future<List<ComposerAttachment>> files() async {
    final hook = pickFiles;
    if (hook != null) return hook();
    return <ComposerAttachment>[
      ComposerAttachment(id: nextId('file'), name: 'Q1-budget.xlsx', kind: ComposerAttachmentKind.file, sizeLabel: '96 KB'),
    ];
  }

  Future<ComposerAttachment?> capture() async {
    final hook = capturePhoto;
    if (hook != null) return hook();
    return ComposerAttachment(id: nextId('camera'), name: 'Camera_0925.JPG', kind: ComposerAttachmentKind.camera, sizeLabel: '3.1 MB');
  }

  Future<String> transcribeMemo(Duration recorded, AppLocale locale) async {
    final hook = transcribe;
    if (hook != null) return hook(recorded);
    return locale == AppLocale.zh
        ? '帮我把 Northstar 的报价发给财务确认，顺便问一下能不能按年付打九折。'
        : 'Send the Northstar quote to Finance for sign-off and ask whether annual billing gets 10% off.';
  }
}

/// Simulated streaming generator for preview mode. Emits a reply chunk by
/// chunk until [stop] is called or the text completes.
class SimulatedStream {
  SimulatedStream({required this.fullText, required this.onChunk, required this.onDone, this.tick = const Duration(milliseconds: 40), this.chunkSize = 6});

  final String fullText;
  final ValueChanged<String> onChunk;
  final VoidCallback onDone;
  final Duration tick;
  final int chunkSize;
  Timer? _timer;
  int _pos = 0;

  bool get isActive => _timer?.isActive ?? false;

  void start() {
    _timer = Timer.periodic(tick, (_) {
      _pos = (_pos + chunkSize).clamp(0, fullText.length);
      onChunk(fullText.substring(0, _pos));
      if (_pos >= fullText.length) {
        _timer?.cancel();
        onDone();
      }
    });
  }

  void stop() => _timer?.cancel();
}

/// Card ids carried in `ChatMessage.data['card']` for interactive rich cards.
abstract final class RichCardType {
  static const String question = 'question';
  static const String userForm = 'user-form';
  static const String processSecrets = 'process-secrets';
  static const String draftReview = 'draft-review';
  static const String screenTakeover = 'screen-takeover';
  static const String mediaMap = 'media-map';
  static const String markdown = 'markdown';
  static const String images = 'images';
}

/// Extra preview transcripts that exercise every rich card. The researcher
/// conversation stays exactly as the approved `05-chat` mockup.
abstract final class ChatShowcase {
  static List<ChatMessage> extraFor(String conversationId) {
    switch (conversationId) {
      case 'conv-engineer':
        return _engineer;
      case 'conv-sales':
        return _sales;
      case 'conv-home':
        return _home;
      case 'conv-finance':
        return _finance;
      default:
        return const <ChatMessage>[];
    }
  }

  static const String _e = 'conv-engineer';
  static const List<ChatMessage> _engineer = <ChatMessage>[
    ChatMessage(id: 'e1', conversationId: _e, role: ChatRole.system, kind: ChatBlockKind.timeDivider, text: LocalizedText('今天 09:02', 'Today 09:02')),
    ChatMessage(
      id: 'e2',
      conversationId: _e,
      role: ChatRole.user,
      kind: ChatBlockKind.text,
      text: LocalizedText('移动端登录 E2E 跑一下，失败的话给我看日志。', 'Run the mobile sign-in E2E and show me logs if it fails.'),
    ),
    ChatMessage(
      id: 'e3',
      conversationId: _e,
      role: ChatRole.tool,
      kind: ChatBlockKind.toolSummary,
      text: LocalizedText('已运行 7 个测试用例 · 1.2s', 'Ran 7 test cases · 1.2s'),
      data: <String, Object?>{
        'detail_zh': 'flutter test integration_test/stage1_test.dart\n7 通过 · 0 失败',
        'detail_en': 'flutter test integration_test/stage1_test.dart\n7 passed · 0 failed',
      },
    ),
    ChatMessage(
      id: 'e4',
      conversationId: _e,
      role: ChatRole.assistant,
      kind: ChatBlockKind.text,
      data: <String, Object?>{'card': RichCardType.markdown},
      text: LocalizedText(
        '## 构建结果\n\n**全部通过**，已推送到 `staging`。关键改动：\n\n- 登录页改为 *液态玻璃* 胶囊\n- 发件箱补发去重\n\n```bash\nflutter test integration_test/stage1_test.dart\n```\n\n| 用例 | 耗时 |\n| --- | --- |\n| login | 0.4s |\n| reconcile | 0.8s |\n\n> 上线前还需要你登录一次测试账号。',
        '## Build result\n\n**All green**, pushed to `staging`. Key changes:\n\n- Sign-in page uses *liquid glass* capsules\n- Outbox resend de-duplication\n\n```bash\nflutter test integration_test/stage1_test.dart\n```\n\n| Case | Time |\n| --- | --- |\n| login | 0.4s |\n| reconcile | 0.8s |\n\n> I still need you to sign in to the test account once before go-live.',
      ),
    ),
    ChatMessage(
      id: 'e5',
      conversationId: _e,
      role: ChatRole.assistant,
      kind: ChatBlockKind.text,
      text: LocalizedText('需要在云电脑里登录 Apple 开发者账号', 'Sign in to the Apple Developer account on the cloud computer'),
      data: <String, Object?>{
        'card': RichCardType.screenTakeover,
        'site': 'developer.apple.com',
        'detail_zh': '页面要求两步验证，我已停在登录页，等你接管输入验证码。',
        'detail_en': 'The page needs 2FA. I stopped on the sign-in page — take over to enter the code.',
      },
    ),
    ChatMessage(
      id: 'e6',
      conversationId: _e,
      role: ChatRole.assistant,
      kind: ChatBlockKind.text,
      text: LocalizedText('需要 TestFlight 上传凭据', 'TestFlight upload credentials needed'),
      data: <String, Object?>{
        'card': RichCardType.processSecrets,
        'fields': <Map<String, String>>[
          <String, String>{'key': 'APP_STORE_CONNECT_KEY_ID', 'zh': '密钥 ID', 'en': 'Key ID'},
          <String, String>{'key': 'APP_STORE_CONNECT_PRIVATE_KEY', 'zh': '私钥', 'en': 'Private key'},
        ],
      },
    ),
  ];

  static const String _s = 'conv-sales';
  static const List<ChatMessage> _sales = <ChatMessage>[
    ChatMessage(id: 's1', conversationId: _s, role: ChatRole.system, kind: ChatBlockKind.timeDivider, text: LocalizedText('周二 16:40', 'Tue 16:40')),
    ChatMessage(
      id: 's2',
      conversationId: _s,
      role: ChatRole.assistant,
      kind: ChatBlockKind.text,
      text: LocalizedText('给 Acme 采购负责人的跟进邮件', 'Follow-up email to the Acme buyer'),
      data: <String, Object?>{
        'card': RichCardType.draftReview,
        'channel': 'email',
        'to': 'lin.wei@acme.com',
        'subject_zh': 'Northstar 方案报价与 SSO 说明',
        'subject_en': 'Northstar quote and SSO details',
        'body_zh': '林经理您好：\n\n附上 Northstar 年度方案报价（含 SAML/OIDC），总价 144 美元/年。如需按年付折扣，我们可以周四电话沟通。\n\n祝好',
        'body_en': 'Hi Lin,\n\nAttached is the Northstar annual quote (SAML/OIDC included) at \$144/year. Happy to discuss annual-billing discounts on Thursday.\n\nBest',
      },
    ),
  ];

  static const String _h = 'conv-home';
  static const List<ChatMessage> _home = <ChatMessage>[
    ChatMessage(id: 'h1', conversationId: _h, role: ChatRole.system, kind: ChatBlockKind.timeDivider, text: LocalizedText('周一 18:20', 'Mon 18:20')),
    ChatMessage(
      id: 'h2',
      conversationId: _h,
      role: ChatRole.assistant,
      kind: ChatBlockKind.text,
      text: LocalizedText('盒马鲜生（滨江店）', 'Hema Fresh (Binjiang)'),
      data: <String, Object?>{
        'card': RichCardType.mediaMap,
        'address_zh': '滨江区江南大道 588 号 · 距家 1.6 km',
        'address_en': '588 Jiangnan Ave, Binjiang · 1.6 km from home',
        'eta_zh': '步行 18 分钟',
        'eta_en': '18 min walk',
      },
    ),
    ChatMessage(
      id: 'h3',
      conversationId: _h,
      role: ChatRole.assistant,
      kind: ChatBlockKind.text,
      text: LocalizedText('客厅摄像头抓拍', 'Living room camera snapshots'),
      data: <String, Object?>{'card': RichCardType.images, 'count': 3},
    ),
  ];

  static const String _f = 'conv-finance';
  static const List<ChatMessage> _finance = <ChatMessage>[
    ChatMessage(id: 'f1', conversationId: _f, role: ChatRole.system, kind: ChatBlockKind.timeDivider, text: LocalizedText('周一 10:05', 'Mon 10:05')),
    ChatMessage(
      id: 'f2',
      conversationId: _f,
      role: ChatRole.assistant,
      kind: ChatBlockKind.text,
      text: LocalizedText('补充差旅报销信息', 'Travel reimbursement details'),
      data: <String, Object?>{
        'card': RichCardType.userForm,
        'fields': <Map<String, Object>>[
          <String, Object>{'key': 'purpose', 'type': 'text', 'zh': '出差事由', 'en': 'Purpose', 'required': true},
          <String, Object>{'key': 'amount', 'type': 'number', 'zh': '金额（元）', 'en': 'Amount (CNY)', 'required': true},
          <String, Object>{
            'key': 'category',
            'type': 'select',
            'zh': '类别',
            'en': 'Category',
            'options': <String>['交通|Transport', '住宿|Lodging', '餐饮|Meals'],
            'required': true,
          },
          <String, Object>{'key': 'invoice', 'type': 'toggle', 'zh': '已取得发票', 'en': 'Invoice received'},
        ],
      },
    ),
  ];
}
