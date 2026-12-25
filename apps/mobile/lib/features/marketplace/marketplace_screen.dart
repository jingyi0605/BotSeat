import 'package:botseat_mobile/design_system/design_system.dart';
import 'package:botseat_mobile/l10n/app_strings.dart';
import 'package:botseat_mobile/state/app_state.dart';
import 'package:flutter/widgets.dart';

import '../settings/shell_kit.dart';

class _TemplateEntry {
  const _TemplateEntry(this.id, this.name, this.desc, this.category, this.avatar);
  final String id;
  final LocalizedText name;
  final LocalizedText desc;
  final String category;
  final BotAvatarSpec avatar;
}

/// `/marketplace` — Role Template Marketplace following single-owner bot creation (`tasks.md` 3.5).
class MarketplaceScreen extends StatefulWidget {
  const MarketplaceScreen({super.key});

  @override
  State<MarketplaceScreen> createState() => _MarketplaceScreenState();
}

class _MarketplaceScreenState extends State<MarketplaceScreen> {
  final TextEditingController _search = TextEditingController();
  final Set<String> _installed = <String>{};

  static const List<_TemplateEntry> _catalog = <_TemplateEntry>[
    _TemplateEntry(
      'mkt-pm',
      LocalizedText('产品经理', 'Product Manager'),
      LocalizedText('撰写 PRD、梳理排期与竞品洞察', 'Drafts PRDs, roadmaps and competitive briefs'),
      'work',
      BotAvatarSpec(BotAvatarColor.purple, BotAvatarShape.bulb),
    ),
    _TemplateEntry(
      'mkt-sec',
      LocalizedText('安全审计师', 'Security Auditor'),
      LocalizedText('核查权限最小化、依赖漏洞与合规清单', 'Reviews least privilege, CVEs and compliance'),
      'work',
      BotAvatarSpec(BotAvatarColor.slate, BotAvatarShape.visor),
    ),
    _TemplateEntry(
      'mkt-coach',
      LocalizedText('英语口语教练', 'English Coach'),
      LocalizedText('日常情景对话、发音纠错与地道表达', 'Daily scenarios, phrasing and pronunciation tips'),
      'life',
      BotAvatarSpec(BotAvatarColor.cyan, BotAvatarShape.round),
    ),
    _TemplateEntry(
      'mkt-chef',
      LocalizedText('膳食营养师', 'Meal Planner'),
      LocalizedText('定制一周减脂/增肌食谱与采购清单', 'Weekly meal plans and grocery checklists'),
      'life',
      BotAvatarSpec(BotAvatarColor.green, BotAvatarShape.capsule),
    ),
  ];

  @override
  void initState() {
    super.initState();
    _search.addListener(() => setState(() {}));
  }

  @override
  void dispose() {
    _search.dispose();
    super.dispose();
  }

  @override
  Widget build(BuildContext context) {
    final controller = AppScope.of(context);
    final s = S.of(context);
    final q = _search.text.trim().toLowerCase();
    final filtered = _catalog.where((t) {
      if (q.isEmpty) return true;
      return t.name.zh.toLowerCase().contains(q) || t.name.en.toLowerCase().contains(q) || t.desc.zh.contains(q);
    }).toList();

    return ShellPage(
      title: s.tr('角色模板市场', 'Role Templates'),
      children: <Widget>[
        Padding(
          padding: const EdgeInsets.fromLTRB(16, 4, 16, 10),
          child: SearchPillField(
            controller: _search,
            placeholder: s.tr('搜索角色模板…', 'Search role templates…'),
          ),
        ),
        GroupedSection(
          header: s.tr('精选模板（安装后归本人独占）', 'FEATURED TEMPLATES'),
          children: <Widget>[
            for (final t in filtered)
              GroupedRow(
                key: ValueKey<String>('marketplace-${t.id}'),
                title: t.name.resolve(s.locale),
                subtitle: t.desc.resolve(s.locale),
                leading: BotAvatar(spec: t.avatar, size: 38),
                trailing: _installed.contains(t.id)
                    ? StatusPill(label: s.tr('已安装', 'Installed'), tone: StatusTone.success)
                    : ChipPill(
                        label: s.tr('安装', 'Install'),
                        selected: true,
                        onTap: () {
                          controller.applyBots(<BotProfile>[
                            ...controller.bots,
                            BotProfile(
                              id: 'bot-${t.id}-${DateTime.now().millisecondsSinceEpoch}',
                              name: t.name,
                              avatar: t.avatar,
                              description: t.desc,
                              privateToOwner: true,
                            ),
                          ]);
                          setState(() => _installed.add(t.id));
                        },
                      ),
              ),
          ],
        ),
      ],
    );
  }
}
