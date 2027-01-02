import 'package:flutter/services.dart';
import 'package:flutter/widgets.dart';

import '../../design_system/design_system.dart';
import '../../l10n/app_strings.dart';
import '../settings/shell_kit.dart';
import 'chat_state.dart';

/// Shared surface for interactive rich message cards (mockup `.bub.bot.q`):
/// static surface fill, never live glass.
class RichCardShell extends StatelessWidget {
  const RichCardShell(
      {super.key,
      required this.child,
      this.widthFactor = 0.94,
      this.padding = const EdgeInsets.fromLTRB(12, 11, 12, 11)});

  final Widget child;
  final double widthFactor;
  final EdgeInsets padding;

  @override
  Widget build(BuildContext context) {
    final p = BotSeatTheme.of(context).palette;
    return Align(
      alignment: Alignment.centerLeft,
      child: FractionallySizedBox(
        widthFactor: widthFactor,
        child: Container(
          padding: padding,
          decoration: BoxDecoration(
            color: p.surface,
            borderRadius: const BorderRadius.only(
              topLeft: Radius.circular(19),
              topRight: Radius.circular(19),
              bottomRight: Radius.circular(19),
              bottomLeft: Radius.circular(7),
            ),
          ),
          child: child,
        ),
      ),
    );
  }
}

/// Header row used by most cards: tinted icon + title (+ optional tag).
class _CardHeader extends StatelessWidget {
  const _CardHeader({required this.icon, required this.title, this.tag, this.tone = StatusTone.neutral});

  final IconData icon;
  final String title;
  final String? tag;
  final StatusTone tone;

  @override
  Widget build(BuildContext context) {
    final theme = BotSeatTheme.of(context);
    final c = theme.palette.status(tone);
    return Row(
      children: <Widget>[
        Container(
          width: 26,
          height: 26,
          decoration: BoxDecoration(color: c.background, borderRadius: BorderRadius.circular(8)),
          child: Icon(icon, size: 15, color: c.foreground),
        ),
        const SizedBox(width: 8),
        Expanded(
            child: Text(title,
                style: theme.typography.rowTitle.copyWith(fontSize: 14), maxLines: 2, overflow: TextOverflow.ellipsis)),
        if (tag != null) StatusPill(label: tag!, tone: tone),
      ],
    );
  }
}

/// Bordered input box hosting an [EditableText].
class _InputBox extends StatelessWidget {
  const _InputBox({required this.child, this.error = false});

  final Widget child;
  final bool error;

  @override
  Widget build(BuildContext context) {
    final p = BotSeatTheme.of(context).palette;
    return Container(
      constraints: const BoxConstraints(minHeight: 38),
      padding: const EdgeInsets.symmetric(horizontal: 11, vertical: 9),
      decoration: BoxDecoration(
        color: p.card,
        borderRadius: BorderRadius.circular(11),
        border: Border.all(color: error ? p.danger : p.hairline, width: error ? 1 : 0.5),
      ),
      child: child,
    );
  }
}

/// Text field with placeholder overlay (no Material).
class CardTextField extends StatelessWidget {
  const CardTextField({
    super.key,
    required this.controller,
    required this.focusNode,
    required this.placeholder,
    this.keyboardType,
    this.maxLines = 1,
    this.error = false,
    this.onChanged,
  });

  final TextEditingController controller;
  final FocusNode focusNode;
  final String placeholder;
  final TextInputType? keyboardType;
  final int maxLines;
  final bool error;
  final ValueChanged<String>? onChanged;

  @override
  Widget build(BuildContext context) {
    final theme = BotSeatTheme.of(context);
    final style = theme.typography.body.copyWith(fontSize: 13.5);
    return GestureDetector(
      behavior: HitTestBehavior.opaque,
      onTap: focusNode.requestFocus,
      child: _InputBox(
        error: error,
        child: Stack(
          children: <Widget>[
            ValueListenableBuilder<TextEditingValue>(
              valueListenable: controller,
              builder: (context, v, _) => v.text.isEmpty
                  ? IgnorePointer(child: Text(placeholder, style: style.copyWith(color: theme.palette.faint)))
                  : const SizedBox.shrink(),
            ),
            BotSeatTextInput(
              controller: controller,
              focusNode: focusNode,
              style: style,
              keyboardType: keyboardType,
              maxLines: maxLines,
              onChanged: onChanged,
            ),
          ],
        ),
      ),
    );
  }
}

/// Small "submitted" confirmation row shown after a card completes.
class _SubmittedRow extends StatelessWidget {
  const _SubmittedRow({required this.label, this.icon = BotSeatIcons.checkCircle});

  final String label;
  final IconData icon;

  @override
  Widget build(BuildContext context) {
    final theme = BotSeatTheme.of(context);
    return Row(
      children: <Widget>[
        Icon(icon, size: 15, color: theme.palette.ok),
        const SizedBox(width: 5),
        Expanded(
            child: Text(label,
                style: theme.typography.secondary
                    .copyWith(color: theme.palette.ok, fontWeight: uiWeight(FontWeight.w600)))),
      ],
    );
  }
}

// =============================================================================
// 1. Question card
// =============================================================================

/// Bot question with single / multi choice options, optional custom answer
/// and a Submit button (mockup `05-chat` bottom card).
class QuestionCard extends StatefulWidget {
  const QuestionCard({
    super.key,
    required this.prompt,
    required this.options,
    this.multiSelect = false,
    this.allowCustom = true,
    this.hint,
    this.initialSelection = const <int>{0},
    this.onSubmit,
  });

  final String prompt;
  final List<String> options;
  final bool multiSelect;
  final bool allowCustom;
  final String? hint;
  final Set<int> initialSelection;
  final void Function(List<String> selected, String? custom)? onSubmit;

  @override
  State<QuestionCard> createState() => _QuestionCardState();
}

class _QuestionCardState extends State<QuestionCard> {
  late Set<int> _selected = Set<int>.of(widget.initialSelection);
  final TextEditingController _custom = TextEditingController();
  final FocusNode _customFocus = FocusNode();
  bool _customOpen = false;
  String? _submitted;

  @override
  void dispose() {
    _custom.dispose();
    _customFocus.dispose();
    super.dispose();
  }

  void _toggle(int i) {
    setState(() {
      if (widget.multiSelect) {
        _selected.contains(i) ? _selected.remove(i) : _selected.add(i);
      } else {
        _selected = <int>{i};
        _customOpen = false;
      }
    });
  }

  void _submit() {
    final picked = <String>[for (final i in _selected.toList()..sort()) widget.options[i]];
    final custom = _customOpen && _custom.text.trim().isNotEmpty ? _custom.text.trim() : null;
    if (picked.isEmpty && custom == null) return;
    widget.onSubmit?.call(_customOpen && !widget.multiSelect ? const <String>[] : picked, custom);
    playHaptic(HapticEffect.success);
    setState(() => _submitted = custom ?? picked.join('、'));
  }

  @override
  Widget build(BuildContext context) {
    final theme = BotSeatTheme.of(context);
    final p = theme.palette;
    final s = context.strings;
    return RichCardShell(
      key: const ValueKey<String>('rich-card-question'),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.start,
        children: <Widget>[
          Text(widget.prompt, style: theme.typography.body.copyWith(fontSize: 13.5, height: 1.42)),
          const SizedBox(height: 8),
          if (_submitted != null)
            _SubmittedRow(label: context.tr('已提交：$_submitted', 'Submitted: $_submitted'))
          else ...<Widget>[
            for (var i = 0; i < widget.options.length; i++) ...<Widget>[
              _OptionRow(
                label: widget.options[i],
                selected: _selected.contains(i) && !(_customOpen && !widget.multiSelect),
                multi: widget.multiSelect,
                onTap: () => _toggle(i),
              ),
              const SizedBox(height: 6),
            ],
            if (widget.allowCustom)
              _customOpen
                  ? CardTextField(
                      key: const ValueKey<String>('question-custom-field'),
                      controller: _custom,
                      focusNode: _customFocus,
                      placeholder: context.tr('输入你的回答', 'Type your answer'),
                    )
                  : GestureDetector(
                      key: const ValueKey<String>('question-custom-toggle'),
                      behavior: HitTestBehavior.opaque,
                      onTap: () {
                        setState(() {
                          _customOpen = true;
                          if (!widget.multiSelect) _selected.clear();
                        });
                        _customFocus.requestFocus();
                      },
                      child: SizedBox(
                        height: 30,
                        child: Row(
                          children: <Widget>[
                            Icon(BotSeatIcons.pencil, size: 13, color: p.muted),
                            const SizedBox(width: 5),
                            Text(context.tr('其他回答…', 'Other answer…'), style: theme.typography.secondary),
                          ],
                        ),
                      ),
                    ),
            const SizedBox(height: 3),
            Row(
              children: <Widget>[
                Expanded(
                  child: Text(widget.hint ?? '', style: theme.typography.caption.copyWith(fontSize: 11.5)),
                ),
                PrimaryActionPill(
                    key: const ValueKey<String>('question-submit'), label: s.submit, compact: true, onPressed: _submit),
              ],
            ),
          ],
        ],
      ),
    );
  }
}

class _OptionRow extends StatelessWidget {
  const _OptionRow({required this.label, required this.selected, required this.multi, required this.onTap});

  final String label;
  final bool selected;
  final bool multi;
  final VoidCallback onTap;

  @override
  Widget build(BuildContext context) {
    final theme = BotSeatTheme.of(context);
    final p = theme.palette;
    final fg = selected ? p.onPrimary : p.text;
    return Semantics(
      button: true,
      selected: selected,
      label: label,
      child: GestureDetector(
        behavior: HitTestBehavior.opaque,
        onTap: () {
          playHaptic(HapticEffect.selection);
          onTap();
        },
        child: Container(
          constraints: const BoxConstraints(minHeight: 36),
          padding: const EdgeInsets.symmetric(horizontal: 11, vertical: 8),
          decoration: BoxDecoration(
            color: selected ? p.primary : p.card,
            borderRadius: BorderRadius.circular(11),
            boxShadow: selected ? null : <BoxShadow>[BoxShadow(color: p.hairline, spreadRadius: 0.5)],
          ),
          child: Row(
            children: <Widget>[
              Container(
                width: 16,
                height: 16,
                decoration: BoxDecoration(
                  shape: multi ? BoxShape.rectangle : BoxShape.circle,
                  borderRadius: multi ? BorderRadius.circular(4) : null,
                  border:
                      Border.all(color: selected ? p.onPrimary : p.faint, width: selected ? (multi ? 1.5 : 4.5) : 1.5),
                ),
                child: multi && selected ? Icon(BotSeatIcons.check, size: 11, color: p.onPrimary) : null,
              ),
              const SizedBox(width: 8),
              Expanded(child: Text(label, style: theme.typography.body.copyWith(fontSize: 13.5, color: fg))),
            ],
          ),
        ),
      ),
    );
  }
}

// =============================================================================
// 2. User form card
// =============================================================================

enum FormFieldType { text, number, select, toggle }

@immutable
class FormFieldSpec {
  const FormFieldSpec(
      {required this.key,
      required this.label,
      this.type = FormFieldType.text,
      this.required = false,
      this.options = const <String>[]});

  final String key;
  final String label;
  final FormFieldType type;
  final bool required;
  final List<String> options;
}

/// Typed form requested by the bot, with required-field validation.
class UserFormCard extends StatefulWidget {
  const UserFormCard({super.key, required this.title, required this.fields, this.onSubmit});

  final String title;
  final List<FormFieldSpec> fields;
  final ValueChanged<Map<String, Object?>>? onSubmit;

  @override
  State<UserFormCard> createState() => _UserFormCardState();
}

class _UserFormCardState extends State<UserFormCard> {
  final Map<String, TextEditingController> _controllers = <String, TextEditingController>{};
  final Map<String, FocusNode> _focus = <String, FocusNode>{};
  final Map<String, Object?> _values = <String, Object?>{};
  final Set<String> _errors = <String>{};
  bool _submitted = false;

  @override
  void initState() {
    super.initState();
    for (final f in widget.fields) {
      if (f.type == FormFieldType.text || f.type == FormFieldType.number) {
        _controllers[f.key] = TextEditingController();
        _focus[f.key] = FocusNode();
      } else if (f.type == FormFieldType.toggle) {
        _values[f.key] = false;
      }
    }
  }

  @override
  void dispose() {
    for (final c in _controllers.values) {
      c.dispose();
    }
    for (final f in _focus.values) {
      f.dispose();
    }
    super.dispose();
  }

  void _submit() {
    final errors = <String>{};
    final out = <String, Object?>{};
    for (final f in widget.fields) {
      Object? v;
      switch (f.type) {
        case FormFieldType.text:
          v = _controllers[f.key]!.text.trim();
          if ((v as String).isEmpty) v = null;
        case FormFieldType.number:
          final raw = _controllers[f.key]!.text.trim();
          v = raw.isEmpty ? null : num.tryParse(raw.replaceAll(',', ''));
          if (raw.isNotEmpty && v == null) errors.add(f.key);
        case FormFieldType.select:
        case FormFieldType.toggle:
          v = _values[f.key];
      }
      if (f.required && v == null) errors.add(f.key);
      out[f.key] = v;
    }
    setState(() {
      _errors
        ..clear()
        ..addAll(errors);
    });
    if (errors.isNotEmpty) {
      playHaptic(HapticEffect.error);
      return;
    }
    widget.onSubmit?.call(out);
    playHaptic(HapticEffect.success);
    setState(() => _submitted = true);
  }

  @override
  Widget build(BuildContext context) {
    final theme = BotSeatTheme.of(context);
    final p = theme.palette;
    return RichCardShell(
      key: const ValueKey<String>('rich-card-user-form'),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.start,
        children: <Widget>[
          _CardHeader(
              icon: BotSeatIcons.list,
              title: widget.title,
              tag: context.tr('表单', 'Form'),
              tone: StatusTone.pendingApproval),
          const SizedBox(height: 10),
          if (_submitted)
            _SubmittedRow(
                label: context.tr('已提交 ${widget.fields.length} 项信息', 'Submitted ${widget.fields.length} fields'))
          else ...<Widget>[
            for (final f in widget.fields) ...<Widget>[
              Row(
                children: <Widget>[
                  Text(f.label,
                      style:
                          theme.typography.secondary.copyWith(fontWeight: uiWeight(FontWeight.w600), color: p.text2)),
                  if (f.required) Text(' *', style: theme.typography.secondary.copyWith(color: p.danger)),
                ],
              ),
              const SizedBox(height: 5),
              _field(f),
              if (_errors.contains(f.key))
                Padding(
                  padding: const EdgeInsets.only(top: 3),
                  child: Text(
                    f.type == FormFieldType.number && _controllers[f.key]!.text.trim().isNotEmpty
                        ? context.tr('请输入有效数字', 'Enter a valid number')
                        : context.tr('此项必填', 'Required'),
                    key: ValueKey<String>('form-error-${f.key}'),
                    style: theme.typography.caption.copyWith(color: p.danger),
                  ),
                ),
              const SizedBox(height: 9),
            ],
            Align(
              alignment: Alignment.centerRight,
              child: PrimaryActionPill(
                  key: const ValueKey<String>('form-submit'),
                  label: context.strings.submit,
                  compact: true,
                  onPressed: _submit),
            ),
          ],
        ],
      ),
    );
  }

  Widget _field(FormFieldSpec f) {
    final theme = BotSeatTheme.of(context);
    switch (f.type) {
      case FormFieldType.text:
      case FormFieldType.number:
        return CardTextField(
          key: ValueKey<String>('form-field-${f.key}'),
          controller: _controllers[f.key]!,
          focusNode: _focus[f.key]!,
          placeholder: f.label,
          error: _errors.contains(f.key),
          keyboardType: f.type == FormFieldType.number
              ? const TextInputType.numberWithOptions(decimal: true)
              : TextInputType.text,
        );
      case FormFieldType.select:
        return Wrap(
          spacing: 6,
          children: <Widget>[
            for (final o in f.options)
              ChipPill(
                key: ValueKey<String>('form-option-${f.key}-$o'),
                label: o,
                selected: _values[f.key] == o,
                outlined: true,
                onTap: () => setState(() {
                  _values[f.key] = o;
                  _errors.remove(f.key);
                }),
              ),
          ],
        );
      case FormFieldType.toggle:
        return Row(
          children: <Widget>[
            Expanded(child: Text(f.label, style: theme.typography.body.copyWith(fontSize: 13.5))),
            CapsuleToggle(
              key: ValueKey<String>('form-toggle-${f.key}'),
              value: _values[f.key] == true,
              semanticLabel: f.label,
              onChanged: (v) => setState(() => _values[f.key] = v),
            ),
          ],
        );
    }
  }
}

// =============================================================================
// 3. process-secrets secure credential card
// =============================================================================

@immutable
class SecretFieldSpec {
  const SecretFieldSpec({required this.key, required this.label});

  /// Environment-variable style key (safe to log).
  final String key;
  final String label;
}

/// `process-secrets` secure credential input. Values are obscured, never
/// autocorrected / learned by the IME, handed to [onSubmit] once and then
/// wiped from the controllers. They are NEVER written to drafts or logs —
/// only the field KEYS are logged.
class SecretCredentialCard extends StatefulWidget {
  const SecretCredentialCard(
      {super.key, required this.title, required this.fields, required this.onSubmit, this.log, this.onCancel});

  final String title;
  final List<SecretFieldSpec> fields;

  /// Receives the secret values exactly once (FFI → encrypted transport).
  final ValueChanged<Map<String, String>> onSubmit;
  final ChatEventLog? log;
  final VoidCallback? onCancel;

  @override
  State<SecretCredentialCard> createState() => _SecretCredentialCardState();
}

class _SecretCredentialCardState extends State<SecretCredentialCard> {
  late final List<TextEditingController> _controllers = <TextEditingController>[
    for (final _ in widget.fields) TextEditingController()
  ];
  late final List<FocusNode> _focus = <FocusNode>[for (final _ in widget.fields) FocusNode()];
  bool _submitted = false;
  bool _cancelled = false;
  bool _missing = false;

  /// Exposed for tests: controllers must be empty after submit.
  @visibleForTesting
  List<String> get debugControllerTexts => <String>[for (final c in _controllers) c.text];

  @override
  void dispose() {
    _wipe();
    for (final c in _controllers) {
      c.dispose();
    }
    for (final f in _focus) {
      f.dispose();
    }
    super.dispose();
  }

  void _wipe() {
    for (final c in _controllers) {
      c.value = TextEditingValue.empty;
    }
  }

  void _submit() {
    if (_controllers.any((c) => c.text.isEmpty)) {
      setState(() => _missing = true);
      playHaptic(HapticEffect.error);
      return;
    }
    final values = <String, String>{
      for (var i = 0; i < widget.fields.length; i++) widget.fields[i].key: _controllers[i].text,
    };
    // Clear memory first so nothing lingers if the callback throws.
    _wipe();
    for (final f in _focus) {
      f.unfocus();
    }
    widget.onSubmit(values);
    values.clear();
    widget.log?.record('process-secrets submitted keys=${widget.fields.map((f) => f.key).join(',')}');
    playHaptic(HapticEffect.success);
    setState(() {
      _submitted = true;
      _missing = false;
    });
  }

  @override
  Widget build(BuildContext context) {
    final theme = BotSeatTheme.of(context);
    final p = theme.palette;
    final style = theme.typography.body.copyWith(fontSize: 13.5, letterSpacing: 1.2);
    return RichCardShell(
      key: const ValueKey<String>('rich-card-process-secrets'),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.start,
        children: <Widget>[
          _CardHeader(
              icon: BotSeatIcons.key,
              title: widget.title,
              tag: context.tr('安全输入', 'Secure'),
              tone: StatusTone.pendingDecision),
          const SizedBox(height: 8),
          Container(
            key: const ValueKey<String>('secrets-notice'),
            padding: const EdgeInsets.symmetric(horizontal: 9, vertical: 7),
            decoration: BoxDecoration(color: p.card, borderRadius: BorderRadius.circular(10)),
            child: Row(
              crossAxisAlignment: CrossAxisAlignment.start,
              children: <Widget>[
                Icon(BotSeatIcons.shield, size: 14, color: p.ok),
                const SizedBox(width: 6),
                Expanded(
                  child: Text(
                    context.tr(
                      '凭据加密直传机器人运行环境，仅本次任务使用；不会保存到草稿、聊天记录或日志。',
                      'Encrypted straight to the bot runtime for this task only — never saved to drafts, chat history or logs.',
                    ),
                    style: theme.typography.caption,
                  ),
                ),
              ],
            ),
          ),
          const SizedBox(height: 10),
          if (_submitted)
            _SubmittedRow(
              icon: BotSeatIcons.lock,
              label: context.tr(
                  '已安全提交 ${widget.fields.length} 项凭据', '${widget.fields.length} credentials submitted securely'),
            )
          else if (_cancelled)
            Text(context.tr('已取消，机器人不会获得凭据', 'Cancelled — the bot will not receive credentials'),
                style: theme.typography.secondary)
          else ...<Widget>[
            for (var i = 0; i < widget.fields.length; i++) ...<Widget>[
              Text(widget.fields[i].label,
                  style: theme.typography.secondary.copyWith(fontWeight: uiWeight(FontWeight.w600), color: p.text2)),
              const SizedBox(height: 5),
              GestureDetector(
                behavior: HitTestBehavior.opaque,
                onTap: _focus[i].requestFocus,
                child: _InputBox(
                  error: _missing && _controllers[i].text.isEmpty,
                  child: Row(
                    children: <Widget>[
                      Icon(BotSeatIcons.lock, size: 13, color: p.muted),
                      const SizedBox(width: 7),
                      Expanded(
                        child: EditableText(
                          key: ValueKey<String>('secret-field-${widget.fields[i].key}'),
                          controller: _controllers[i],
                          focusNode: _focus[i],
                          style: style,
                          cursorColor: p.chatInsertion,
                          backgroundCursorColor: p.muted,
                          obscureText: true,
                          autocorrect: false,
                          enableSuggestions: false,
                          enableIMEPersonalizedLearning: false,
                          keyboardType: TextInputType.visiblePassword,
                          maxLines: 1,
                          inputFormatters: <TextInputFormatter>[FilteringTextInputFormatter.deny(RegExp(r'[\n\r]'))],
                        ),
                      ),
                    ],
                  ),
                ),
              ),
              const SizedBox(height: 8),
            ],
            Row(
              children: <Widget>[
                Expanded(
                  child: GestureDetector(
                    behavior: HitTestBehavior.opaque,
                    onTap: () {
                      _wipe();
                      setState(() => _cancelled = true);
                      widget.onCancel?.call();
                    },
                    child: SizedBox(
                        height: 44,
                        child: Align(
                            alignment: Alignment.centerLeft,
                            child: Text(context.strings.cancel, style: theme.typography.secondary))),
                  ),
                ),
                PrimaryActionPill(
                  key: const ValueKey<String>('secrets-submit'),
                  label: context.tr('安全提交', 'Submit securely'),
                  icon: BotSeatIcons.lock,
                  compact: true,
                  onPressed: _submit,
                ),
              ],
            ),
          ],
        ],
      ),
    );
  }
}

// =============================================================================
// 4. External draft review card
// =============================================================================

enum DraftReviewState { pending, approved, rejected }

/// Email / IM draft the bot wants to send externally: Approve / Edit / Reject.
class DraftReviewCard extends StatefulWidget {
  const DraftReviewCard({
    super.key,
    required this.title,
    required this.recipient,
    required this.subject,
    required this.body,
    this.channel = 'email',
    this.onApprove,
    this.onReject,
  });

  final String title;
  final String recipient;
  final String subject;
  final String body;
  final String channel;
  final ValueChanged<String>? onApprove;
  final VoidCallback? onReject;

  @override
  State<DraftReviewCard> createState() => _DraftReviewCardState();
}

class _DraftReviewCardState extends State<DraftReviewCard> {
  late final TextEditingController _body = TextEditingController(text: widget.body);
  final FocusNode _focus = FocusNode();
  bool _editing = false;
  DraftReviewState _state = DraftReviewState.pending;

  @override
  void dispose() {
    _body.dispose();
    _focus.dispose();
    super.dispose();
  }

  @override
  Widget build(BuildContext context) {
    final theme = BotSeatTheme.of(context);
    final p = theme.palette;
    final small = theme.typography.secondary;
    return RichCardShell(
      key: const ValueKey<String>('rich-card-draft-review'),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.start,
        children: <Widget>[
          _CardHeader(
            icon: widget.channel == 'email' ? BotSeatIcons.mail : BotSeatIcons.message,
            title: widget.title,
            tag: context.tr('待审阅', 'Review'),
            tone: StatusTone.pendingAcceptance,
          ),
          const SizedBox(height: 9),
          Container(
            width: double.infinity,
            padding: const EdgeInsets.all(11),
            decoration: BoxDecoration(
                color: p.card,
                borderRadius: BorderRadius.circular(12),
                boxShadow: <BoxShadow>[BoxShadow(color: p.hairline, spreadRadius: 0.5)]),
            child: Column(
              crossAxisAlignment: CrossAxisAlignment.start,
              children: <Widget>[
                Text.rich(TextSpan(children: <InlineSpan>[
                  TextSpan(text: context.tr('收件人  ', 'To  '), style: small),
                  TextSpan(text: widget.recipient, style: small.copyWith(color: p.text)),
                ])),
                const SizedBox(height: 2),
                Text.rich(TextSpan(children: <InlineSpan>[
                  TextSpan(text: context.tr('主题  ', 'Subject  '), style: small),
                  TextSpan(
                      text: widget.subject,
                      style: small.copyWith(color: p.text, fontWeight: uiWeight(FontWeight.w600))),
                ])),
                Padding(
                    padding: const EdgeInsets.symmetric(vertical: 7),
                    child: Container(height: 0.5, color: p.separator)),
                if (_editing)
                  BotSeatTextInput(
                    key: const ValueKey<String>('draft-review-editor'),
                    controller: _body,
                    focusNode: _focus,
                    maxLines: 10,
                    minLines: 3,
                    style: theme.typography.body.copyWith(fontSize: 13.5),
                  )
                else
                  Text(_body.text,
                      style: theme.typography.body.copyWith(fontSize: 13.5, color: p.text2),
                      maxLines: 8,
                      overflow: TextOverflow.ellipsis),
              ],
            ),
          ),
          const SizedBox(height: 8),
          switch (_state) {
            DraftReviewState.approved => _SubmittedRow(label: context.tr('已批准发送', 'Approved to send')),
            DraftReviewState.rejected =>
              Text(context.tr('已退回，机器人不会发送', 'Rejected — will not be sent'), style: small.copyWith(color: p.danger)),
            DraftReviewState.pending => Row(
                children: <Widget>[
                  PrimaryActionPill(
                    key: const ValueKey<String>('draft-reject'),
                    label: context.tr('退回', 'Reject'),
                    secondary: true,
                    compact: true,
                    onPressed: () {
                      widget.onReject?.call();
                      setState(() => _state = DraftReviewState.rejected);
                    },
                  ),
                  const SizedBox(width: 6),
                  PrimaryActionPill(
                    key: const ValueKey<String>('draft-edit'),
                    label: _editing ? context.strings.done : context.strings.edit,
                    secondary: true,
                    compact: true,
                    onPressed: () {
                      setState(() => _editing = !_editing);
                      if (_editing) _focus.requestFocus();
                    },
                  ),
                  const Spacer(),
                  PrimaryActionPill(
                    key: const ValueKey<String>('draft-approve'),
                    label: context.tr('批准发送', 'Approve'),
                    compact: true,
                    onPressed: () {
                      widget.onApprove?.call(_body.text);
                      setState(() {
                        _editing = false;
                        _state = DraftReviewState.approved;
                      });
                    },
                  ),
                ],
              ),
          },
        ],
      ),
    );
  }
}

// =============================================================================
// 5. Screen-control login takeover card
// =============================================================================

enum TakeoverState { waiting, inControl, done }

/// The bot paused on a login page in its cloud computer and needs the user
/// to take over the screen (Spec screen-control endpoints).
class ScreenTakeoverCard extends StatefulWidget {
  const ScreenTakeoverCard(
      {super.key, required this.title, required this.site, required this.detail, this.onTakeover, this.onDone});

  final String title;
  final String site;
  final String detail;
  final VoidCallback? onTakeover;
  final VoidCallback? onDone;

  @override
  State<ScreenTakeoverCard> createState() => _ScreenTakeoverCardState();
}

class _ScreenTakeoverCardState extends State<ScreenTakeoverCard> {
  TakeoverState _state = TakeoverState.waiting;

  @override
  Widget build(BuildContext context) {
    final theme = BotSeatTheme.of(context);
    final p = theme.palette;
    final (label, tone) = switch (_state) {
      TakeoverState.waiting => (context.tr('等待接管', 'Waiting'), StatusTone.pendingDecision),
      TakeoverState.inControl => (context.tr('你正在控制', 'You are in control'), StatusTone.pendingApproval),
      TakeoverState.done => (context.tr('已交还', 'Handed back'), StatusTone.success),
    };
    return RichCardShell(
      key: const ValueKey<String>('rich-card-screen-takeover'),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.start,
        children: <Widget>[
          _CardHeader(icon: BotSeatIcons.display, title: widget.title, tag: label, tone: tone),
          const SizedBox(height: 9),
          // Static screen thumbnail of the paused login page.
          Container(
            height: 92,
            width: double.infinity,
            decoration: BoxDecoration(
                color: p.isDark ? const Color(0xFF0E0E10) : const Color(0xFF1C1C1E),
                borderRadius: BorderRadius.circular(12)),
            child: Stack(
              children: <Widget>[
                Positioned(
                  left: 12,
                  top: 10,
                  child: Text(widget.site, style: theme.typography.caption.copyWith(color: const Color(0xB3FFFFFF))),
                ),
                Center(
                  child: Container(
                    width: 150,
                    padding: const EdgeInsets.all(8),
                    decoration: BoxDecoration(color: const Color(0xFFF2F2F7), borderRadius: BorderRadius.circular(8)),
                    child: Column(
                      mainAxisSize: MainAxisSize.min,
                      children: <Widget>[
                        Container(height: 8, color: const Color(0xFFD1D1D6)),
                        const SizedBox(height: 5),
                        Container(height: 8, color: const Color(0xFFD1D1D6)),
                        const SizedBox(height: 6),
                        Container(
                            height: 12,
                            decoration:
                                BoxDecoration(color: const Color(0xFF016CEC), borderRadius: BorderRadius.circular(3))),
                      ],
                    ),
                  ),
                ),
                if (_state == TakeoverState.waiting) const Positioned(right: 10, top: 9, child: _LiveDot()),
              ],
            ),
          ),
          const SizedBox(height: 8),
          Text(widget.detail, style: theme.typography.secondary.copyWith(color: p.text2)),
          const SizedBox(height: 6),
          if (_state == TakeoverState.done)
            _SubmittedRow(label: context.tr('登录完成，机器人继续执行', 'Signed in — the bot continues'))
          else
            Row(
              children: <Widget>[
                const Spacer(),
                if (_state == TakeoverState.inControl) ...<Widget>[
                  PrimaryActionPill(
                    key: const ValueKey<String>('takeover-done'),
                    label: context.tr('已完成登录', 'Done signing in'),
                    secondary: true,
                    compact: true,
                    onPressed: () {
                      widget.onDone?.call();
                      setState(() => _state = TakeoverState.done);
                    },
                  ),
                  const SizedBox(width: 6),
                ],
                PrimaryActionPill(
                  key: const ValueKey<String>('takeover-action'),
                  label: context.tr('接管云电脑', 'Take over cloud computer'),
                  icon: BotSeatIcons.display,
                  compact: true,
                  onPressed: () {
                    widget.onTakeover?.call();
                    setState(() => _state = TakeoverState.inControl);
                  },
                ),
              ],
            ),
        ],
      ),
    );
  }
}

class _LiveDot extends StatelessWidget {
  const _LiveDot();

  @override
  Widget build(BuildContext context) {
    return Row(
      mainAxisSize: MainAxisSize.min,
      children: <Widget>[
        Container(
            width: 6, height: 6, decoration: const BoxDecoration(color: Color(0xFFFF453A), shape: BoxShape.circle)),
        const SizedBox(width: 4),
        Text('LIVE',
            style: TextStyle(
                inherit: false, fontSize: 9.5, fontWeight: uiWeight(FontWeight.w700), color: Color(0xCCFFFFFF))),
      ],
    );
  }
}

// =============================================================================
// 6. Rich media / map preview card
// =============================================================================

/// Location preview with a drawn map tile, address, ETA and "open map".
class MediaMapCard extends StatelessWidget {
  const MediaMapCard({super.key, required this.title, required this.address, this.eta, this.onOpenMap, this.onShare});

  final String title;
  final String address;
  final String? eta;
  final VoidCallback? onOpenMap;
  final VoidCallback? onShare;

  @override
  Widget build(BuildContext context) {
    final theme = BotSeatTheme.of(context);
    final p = theme.palette;
    return RichCardShell(
      key: const ValueKey<String>('rich-card-media-map'),
      padding: const EdgeInsets.all(6),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.start,
        children: <Widget>[
          GestureDetector(
            key: const ValueKey<String>('map-tile'),
            onTap: onOpenMap,
            child: ClipRRect(
              borderRadius: BorderRadius.circular(14),
              child: SizedBox(
                  height: 132, width: double.infinity, child: CustomPaint(painter: MapTilePainter(dark: p.isDark))),
            ),
          ),
          Padding(
            padding: const EdgeInsets.fromLTRB(7, 8, 4, 2),
            child: Row(
              children: <Widget>[
                Expanded(
                  child: Column(
                    crossAxisAlignment: CrossAxisAlignment.start,
                    children: <Widget>[
                      Text(title, style: theme.typography.rowTitle.copyWith(fontSize: 14)),
                      const SizedBox(height: 1),
                      Text(address, style: theme.typography.secondary, maxLines: 2, overflow: TextOverflow.ellipsis),
                      if (eta != null) ...<Widget>[
                        const SizedBox(height: 2),
                        Text(eta!,
                            style:
                                theme.typography.caption.copyWith(color: p.ok, fontWeight: uiWeight(FontWeight.w600))),
                      ],
                    ],
                  ),
                ),
                PrimaryActionPill(
                  key: const ValueKey<String>('map-open'),
                  label: context.tr('打开地图', 'Open map'),
                  icon: BotSeatIcons.map,
                  compact: true,
                  onPressed: onOpenMap,
                ),
              ],
            ),
          ),
        ],
      ),
    );
  }
}

/// Stylised street map with a pin (no network tiles in preview mode).
class MapTilePainter extends CustomPainter {
  MapTilePainter({required this.dark});

  final bool dark;

  @override
  void paint(Canvas canvas, Size size) {
    final w = size.width, h = size.height;
    canvas.drawRect(Offset.zero & size, Paint()..color = dark ? const Color(0xFF26282B) : const Color(0xFFEDEAE3));
    final park = Paint()..color = dark ? const Color(0xFF2D3B30) : const Color(0xFFCFE6C4);
    canvas.drawRRect(
        RRect.fromRectAndRadius(Rect.fromLTWH(w * 0.08, h * 0.1, w * 0.26, h * 0.36), const Radius.circular(8)), park);
    final water = Path()
      ..moveTo(0, h * 0.82)
      ..quadraticBezierTo(w * 0.4, h * 0.7, w, h * 0.9)
      ..lineTo(w, h)
      ..lineTo(0, h)
      ..close();
    canvas.drawPath(water, Paint()..color = dark ? const Color(0xFF1E3346) : const Color(0xFFB9D7EE));
    final road = Paint()
      ..color = dark ? const Color(0xFF3B3E42) : const Color(0xFFFFFFFF)
      ..strokeWidth = 7
      ..strokeCap = StrokeCap.round;
    canvas.drawLine(Offset(0, h * 0.58), Offset(w, h * 0.5), road);
    canvas.drawLine(Offset(w * 0.46, 0), Offset(w * 0.56, h), road);
    road.strokeWidth = 4;
    canvas.drawLine(Offset(w * 0.72, 0), Offset(w * 0.82, h * 0.78), road);
    canvas.drawLine(Offset(0, h * 0.24), Offset(w * 0.6, h * 0.3), road);
    // Route line.
    final route = Paint()
      ..color = const Color(0xFF016CEC)
      ..strokeWidth = 3.5
      ..style = PaintingStyle.stroke
      ..strokeCap = StrokeCap.round;
    canvas.drawPath(
      Path()
        ..moveTo(w * 0.2, h * 0.6)
        ..lineTo(w * 0.51, h * 0.545)
        ..lineTo(w * 0.535, h * 0.38),
      route,
    );
    canvas.drawCircle(Offset(w * 0.2, h * 0.6), 5, Paint()..color = const Color(0xFF016CEC));
    canvas.drawCircle(Offset(w * 0.2, h * 0.6), 2.5, Paint()..color = const Color(0xFFFFFFFF));
    // Pin.
    final pin = Offset(w * 0.535, h * 0.36);
    canvas.drawCircle(pin.translate(0, -12), 10, Paint()..color = const Color(0xFFFF3B30));
    canvas.drawPath(
      Path()
        ..moveTo(pin.dx - 6, pin.dy - 7)
        ..lineTo(pin.dx, pin.dy + 2)
        ..lineTo(pin.dx + 6, pin.dy - 7)
        ..close(),
      Paint()..color = const Color(0xFFFF3B30),
    );
    canvas.drawCircle(pin.translate(0, -12), 3.5, Paint()..color = const Color(0xFFFFFFFF));
  }

  @override
  bool shouldRepaint(MapTilePainter oldDelegate) => oldDelegate.dark != dark;
}

// =============================================================================
// 7. routine-webhook-secret single-use approval card
// =============================================================================

/// Interactive approval card presented when a bot requests one-time access to a
/// routine's webhook URL and Bearer secret for external/local configuration.
class WebhookSecretApprovalCard extends StatefulWidget {
  const WebhookSecretApprovalCard({
    super.key,
    required this.routineName,
    required this.callbackUrl,
    required this.reason,
    required this.initialState,
    this.onApprove,
    this.onDeny,
  });

  final String routineName;
  final String callbackUrl;
  final String reason;
  final String initialState;
  final Future<void> Function()? onApprove;
  final Future<void> Function()? onDeny;

  @override
  State<WebhookSecretApprovalCard> createState() => _WebhookSecretApprovalCardState();
}

class _WebhookSecretApprovalCardState extends State<WebhookSecretApprovalCard> {
  late String _state = widget.initialState;
  bool _busy = false;
  String? _error;

  @override
  void didUpdateWidget(WebhookSecretApprovalCard oldWidget) {
    super.didUpdateWidget(oldWidget);
    if (oldWidget.initialState != widget.initialState) {
      _state = widget.initialState;
    }
  }

  Future<void> _decide(bool approve) async {
    if (_busy) return;
    setState(() {
      _busy = true;
      _error = null;
    });
    try {
      if (approve) {
        await widget.onApprove?.call();
        if (mounted) setState(() => _state = 'approved');
      } else {
        await widget.onDeny?.call();
        if (mounted) setState(() => _state = 'rejected');
      }
      playHaptic(HapticEffect.success);
    } catch (err) {
      if (mounted) setState(() => _error = err.toString());
    } finally {
      if (mounted) setState(() => _busy = false);
    }
  }

  @override
  Widget build(BuildContext context) {
    final s = S.of(context);
    final theme = BotSeatTheme.of(context);
    final p = theme.palette;
    final isPending = _state == 'pending';
    final tone = (_state == 'approved' || _state == 'consumed')
        ? StatusTone.success
        : (_state == 'rejected' || _state == 'denied' || _state == 'expired')
            ? StatusTone.overdue
            : StatusTone.pendingApproval;
    final tag = switch (_state) {
      'consumed' => s.tr('已领取', 'Retrieved'),
      'approved' => s.tr('已批准', 'Approved'),
      'rejected' || 'denied' => s.tr('已拒绝', 'Denied'),
      'expired' => s.tr('已过期', 'Expired'),
      _ => s.tr('等待批准', 'Pending'),
    };

    return RichCardShell(
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.start,
        children: <Widget>[
          _CardHeader(
            icon: BotSeatIcons.lock,
            title: s.tr('申请获取例程 Webhook 密钥', 'Routine Webhook Secret Request'),
            tag: tag,
            tone: tone,
          ),
          const SizedBox(height: 10),
          Container(
            width: double.infinity,
            padding: const EdgeInsets.all(10),
            decoration: BoxDecoration(
              color: p.card,
              borderRadius: BorderRadius.circular(11),
              border: Border.all(color: p.hairline, width: 0.5),
            ),
            child: Column(
              crossAxisAlignment: CrossAxisAlignment.start,
              children: <Widget>[
                if (widget.routineName.isNotEmpty) ...<Widget>[
                  Text(s.tr('目标例程', 'Routine'), style: theme.typography.caption),
                  const SizedBox(height: 2),
                  Text(widget.routineName, style: theme.typography.rowTitle),
                ],
                if (widget.callbackUrl.isNotEmpty) ...<Widget>[
                  const SizedBox(height: 8),
                  Text(s.tr('Webhook 地址', 'Webhook URL'), style: theme.typography.caption),
                  const SizedBox(height: 2),
                  Text(
                    widget.callbackUrl,
                    style: theme.typography.caption.copyWith(color: p.text2, fontFamily: 'monospace'),
                  ),
                ],
                if (widget.reason.isNotEmpty) ...<Widget>[
                  const SizedBox(height: 8),
                  Text(s.tr('配置用途', 'Purpose'), style: theme.typography.caption),
                  const SizedBox(height: 2),
                  Text(widget.reason, style: theme.typography.secondary.copyWith(color: p.text)),
                ],
              ],
            ),
          ),
          if (_error != null) ...<Widget>[
            const SizedBox(height: 8),
            Text(_error!, style: theme.typography.caption.copyWith(color: p.danger)),
          ],
          if (isPending) ...<Widget>[
            const SizedBox(height: 8),
            Text(
              s.tr(
                '批准后仅授权机器人本次单次获取该例程的 Webhook 密钥用于配置，聊天中不会保留明文。',
                'Approving grants a one-time retrieval for setup. Plaintext is never kept in chat.',
              ),
              style: theme.typography.caption,
            ),
            const SizedBox(height: 10),
            Row(
              children: <Widget>[
                Expanded(
                  child: PrimaryActionPill(
                    label: _busy ? s.tr('处理中…', 'Working…') : s.tr('批准本次获取', 'Approve Once'),
                    expand: true,
                    onPressed: _busy ? null : () => _decide(true),
                  ),
                ),
                const SizedBox(width: 8),
                InlineCapsuleButton(
                  label: s.tr('拒绝', 'Deny'),
                  outlined: true,
                  onPressed: _busy ? null : () => _decide(false),
                ),
              ],
            ),
          ],
        ],
      ),
    );
  }
}
