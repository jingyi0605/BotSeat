/// Spec 005.4 — Server-driven built-in tool grouping, identifier matching,
/// smart-mode detection, plugin tool display helpers, and task-settings merge
/// logic for mobile Tool Management.
///
/// Built-in tool entries are fetched at runtime from
/// `GET /api/v0/server-settings/tasks/builtin-tools` (backed by
/// `botseat-core::tool_contracts::ToolContractRegistry::global()`); no static
/// tool schemas or contracts are duplicated in Dart.
library;

class BuiltinToolEntry {
  const BuiltinToolEntry({
    required this.name,
    required this.group,
    this.identifier,
    this.description = '',
    this.enterpriseOnly = false,
  });

  final String name;
  final String group;
  final String? identifier;
  final String description;
  final bool enterpriseOnly;

  factory BuiltinToolEntry.fromJson(Map<dynamic, dynamic> json) {
    return BuiltinToolEntry(
      name: (json['name'] ?? '').toString(),
      group: (json['group'] ?? 'other').toString(),
      identifier: json['identifier']?.toString(),
      description: (json['description'] ?? '').toString(),
      enterpriseOnly: json['enterpriseOnly'] == true,
    );
  }

  String displayTitle() => humanizeToolName(name);
}

class BuiltinToolGroup {
  const BuiltinToolGroup({
    required this.id,
    required this.en,
    required this.zh,
    required this.tools,
    this.enterpriseOnly = false,
  });

  final String id;
  final String en;
  final String zh;
  final bool enterpriseOnly;
  final List<BuiltinToolEntry> tools;

  String name({required bool isZh}) => isZh ? zh : en;
}

const List<({String id, String en, String zh, bool enterpriseOnly})> _kGroupDisplayMeta =
    <({String id, String en, String zh, bool enterpriseOnly})>[
  (id: 'files', en: 'Files & commands', zh: '文件与命令', enterpriseOnly: false),
  (id: 'web', en: 'Internet', zh: '网络', enterpriseOnly: false),
  (id: 'browser', en: 'Browser', zh: '浏览器', enterpriseOnly: false),
  (id: 'screen', en: 'Screen & computers', zh: '屏幕与电脑', enterpriseOnly: false),
  (id: 'helpers', en: 'Helpers & collaboration', zh: '帮手与协作', enterpriseOnly: false),
  (id: 'messages', en: 'Messages & chats', zh: '消息与对话', enterpriseOnly: false),
  (id: 'imessage', en: 'Messages on Mac', zh: 'Mac 信息', enterpriseOnly: false),
  (id: 'memory', en: 'Memory, skills & routines', zh: '记忆、技能与例行任务', enterpriseOnly: false),
  (id: 'goals', en: 'Goals & to-dos', zh: '目标与待办', enterpriseOnly: false),
  (id: 'plugins', en: 'Plugin management', zh: '插件管理', enterpriseOnly: false),
  (id: 'privacy', en: 'Passwords, location & usage', zh: '密码、位置与用量', enterpriseOnly: false),
  (id: 'enterprise', en: 'Enterprise templates', zh: '企业模板', enterpriseOnly: true),
  (id: 'other', en: 'Other built-in tools', zh: '其他内置能力', enterpriseOnly: false),
];

/// Groups server-provided built-in tools in deterministic UI order.
List<BuiltinToolGroup> groupBuiltinTools(
  List<BuiltinToolEntry> tools, {
  required bool isEnterprise,
}) {
  final buckets = <String, List<BuiltinToolEntry>>{};
  for (final tool in tools) {
    if (tool.name.isEmpty) continue;
    if (tool.enterpriseOnly && !isEnterprise) continue;
    final key = tool.group.isEmpty ? 'other' : tool.group;
    buckets.putIfAbsent(key, () => <BuiltinToolEntry>[]).add(tool);
  }

  final out = <BuiltinToolGroup>[];
  final consumed = <String>{};
  for (final meta in _kGroupDisplayMeta) {
    if (meta.enterpriseOnly && !isEnterprise) continue;
    final list = buckets[meta.id];
    if (list == null || list.isEmpty) continue;
    consumed.add(meta.id);
    out.add(BuiltinToolGroup(
      id: meta.id,
      en: meta.en,
      zh: meta.zh,
      enterpriseOnly: meta.enterpriseOnly,
      tools: list,
    ));
  }
  for (final entry in buckets.entries) {
    if (consumed.contains(entry.key) || entry.value.isEmpty) continue;
    final title = humanizeToolName(entry.key);
    out.add(BuiltinToolGroup(
      id: entry.key,
      en: title,
      zh: title,
      tools: entry.value,
    ));
  }
  return out;
}

/// Mirror of `canonical_tool_identifier` (Rust).
String builtinToolIdentifier(String name) {
  if (name == 'Computer') return 'OPENAI_COMPUTER_USE';
  return name.replaceAll(RegExp(r'[^A-Za-z0-9]'), '_').toUpperCase();
}

/// Mirror of `camel_to_screaming_snake` (Rust), e.g. `WebSearch` -> `WEB_SEARCH`.
String _camelToScreamingSnake(String name) {
  final out = StringBuffer();
  final chars = name.split('');
  for (var i = 0; i < chars.length; i++) {
    final c = chars[i];
    if (!RegExp(r'[A-Za-z0-9]').hasMatch(c)) {
      final s = out.toString();
      if (s.isNotEmpty && !s.endsWith('_')) out.write('_');
      continue;
    }
    if (RegExp(r'[A-Z]').hasMatch(c) && i > 0) {
      final prev = chars[i - 1];
      final next = i + 1 < chars.length ? chars[i + 1] : null;
      final nextIsLower = next != null && RegExp(r'[a-z]').hasMatch(next);
      final s = out.toString();
      if ((RegExp(r'[a-z0-9]').hasMatch(prev) || (RegExp(r'[A-Z]').hasMatch(prev) && nextIsLower)) &&
          !s.endsWith('_')) {
        out.write('_');
      }
    }
    out.write(c.toUpperCase());
  }
  return out.toString();
}

/// Every stored identifier that blocks [name].
List<String> builtinToolAliases(String name, {String? serverIdentifier}) {
  final ids = <String>{
    if (serverIdentifier != null && serverIdentifier.isNotEmpty) serverIdentifier,
    builtinToolIdentifier(name),
    _camelToScreamingSnake(name),
  };
  if (name == 'Computer') ids.add('COMPUTER');
  return ids.toList(growable: false);
}

bool isBuiltinToolBlocked(String name, List<String> disabled, {String? serverIdentifier}) {
  return builtinToolAliases(name, serverIdentifier: serverIdentifier).any(disabled.contains);
}

List<String> setBuiltinToolBlocked(
  String name,
  bool blocked,
  List<String> disabled, {
  String? serverIdentifier,
}) {
  final aliases = builtinToolAliases(name, serverIdentifier: serverIdentifier);
  final rest = disabled.where((id) => !aliases.contains(id)).toList();
  if (blocked) {
    final canonical =
        (serverIdentifier != null && serverIdentifier.isNotEmpty) ? serverIdentifier : builtinToolIdentifier(name);
    rest.add(canonical);
  }
  return rest;
}

Set<String> catalogIdentifierSet(List<BuiltinToolGroup> groups) {
  final ids = <String>{};
  for (final g in groups) {
    for (final t in g.tools) {
      ids.addAll(builtinToolAliases(t.name, serverIdentifier: t.identifier));
    }
  }
  return ids;
}

int builtinCustomCount({
  required List<BuiltinToolGroup> groups,
  required bool graphicalAvailable,
  required List<String> disabledToolIdentifiers,
}) {
  var blockedSwitches = 0;
  for (final g in groups) {
    for (final tool in g.tools) {
      if (isBuiltinToolBlocked(tool.name, disabledToolIdentifiers, serverIdentifier: tool.identifier)) {
        blockedSwitches++;
      }
    }
  }
  final known = catalogIdentifierSet(groups);
  final extraIds = disabledToolIdentifiers.where((id) => !known.contains(id)).toSet().length;
  return blockedSwitches + extraIds + (graphicalAvailable ? 0 : 1);
}

/// Merge tool fields into the latest `TaskConfiguration` without clobbering `executorProfiles`.
Map<String, Object?> mergeTaskToolFields({
  required Map<String, dynamic> latest,
  required bool graphicalAvailable,
  required List<String> disabledToolIdentifiers,
  required bool isEnterprise,
}) {
  if (isEnterprise) {
    return <String, Object?>{
      'executorProfiles': const <Object?>[],
      'graphicalAvailable': graphicalAvailable,
      'disabledToolIdentifiers': disabledToolIdentifiers,
    };
  }
  final defaultProfile = latest['defaultExecutorProfile']?.toString();
  return <String, Object?>{
    'executorProfiles': latest['executorProfiles'] is List ? latest['executorProfiles'] : const <Object?>[],
    if (defaultProfile != null && defaultProfile.isNotEmpty) 'defaultExecutorProfile': defaultProfile,
    'graphicalAvailable': graphicalAvailable,
    'disabledToolIdentifiers': disabledToolIdentifiers,
  };
}

/// Parsed plugin tool entry from `GET /api/v0/plugins`.
class PluginToolPolicyEntry {
  const PluginToolPolicyEntry({
    required this.name,
    required this.source,
    required this.access,
    required this.catalogMode,
    required this.approval,
    this.pluginKey,
    this.toolName,
    this.pluginNameZh,
    this.pluginNameEn,
    this.titleZh,
    this.titleEn,
    this.summaryZh,
    this.summaryEn,
    this.description,
    this.risk,
    this.approvalCustomized,
    this.catalogModeCustomized,
  });

  final String name;
  final String source;
  final String access;
  final String catalogMode;
  final String approval;
  final String? pluginKey;
  final String? toolName;
  final String? pluginNameZh;
  final String? pluginNameEn;
  final String? titleZh;
  final String? titleEn;
  final String? summaryZh;
  final String? summaryEn;
  final String? description;
  final String? risk;
  final bool? approvalCustomized;
  final bool? catalogModeCustomized;

  factory PluginToolPolicyEntry.fromJson(Map<dynamic, dynamic> json) {
    Map<dynamic, dynamic>? mapOf(Object? raw) => raw is Map ? raw : null;
    final pName = mapOf(json['pluginName']);
    final tName = mapOf(json['title']);
    final sum = mapOf(json['summary']);
    return PluginToolPolicyEntry(
      name: (json['name'] ?? '').toString(),
      source: (json['source'] ?? 'MCP').toString(),
      access: (json['access'] ?? 'write').toString(),
      catalogMode: (json['catalogMode'] ?? 'auto').toString(),
      approval: (json['approval'] ?? 'ask').toString(),
      pluginKey: json['pluginKey']?.toString(),
      toolName: json['toolName']?.toString(),
      pluginNameZh: pName?['zhCn']?.toString(),
      pluginNameEn: pName?['en']?.toString(),
      titleZh: tName?['zhCn']?.toString(),
      titleEn: tName?['en']?.toString(),
      summaryZh: sum?['zhCn']?.toString(),
      summaryEn: sum?['en']?.toString(),
      description: json['description']?.toString(),
      risk: json['risk']?.toString(),
      approvalCustomized: json['approvalCustomized'] is bool ? json['approvalCustomized'] as bool : null,
      catalogModeCustomized: json['catalogModeCustomized'] is bool ? json['catalogModeCustomized'] as bool : null,
    );
  }

  String get effectivePluginKey {
    if (pluginKey != null && pluginKey!.isNotEmpty) return pluginKey!;
    final idx = name.indexOf(':');
    return idx > 0 ? name.substring(0, idx) : source;
  }

  String get effectiveToolName {
    if (toolName != null && toolName!.isNotEmpty) return toolName!;
    final idx = name.indexOf(':');
    return idx > 0 ? name.substring(idx + 1) : name;
  }

  String get effectiveRisk => risk ?? (access == 'read' ? 'read' : 'write');

  bool get isCustomized {
    final defaultApproval = (access == 'read' || effectivePluginKey == 'whatsapp') ? 'allow' : 'ask';
    final appCustom = approvalCustomized ?? (approval != defaultApproval);
    final modeCustom = catalogModeCustomized ?? (catalogMode != 'auto');
    return appCustom || modeCustom;
  }

  String displayPluginName({required bool isZh}) {
    final preferred = isZh ? (pluginNameZh ?? pluginNameEn) : (pluginNameEn ?? pluginNameZh);
    if (preferred != null && preferred.trim().isNotEmpty) return preferred.trim();
    return effectivePluginKey;
  }

  String displayTitle({required bool isZh}) {
    final preferred = isZh ? (titleZh ?? titleEn) : (titleEn ?? titleZh);
    if (preferred != null && preferred.trim().isNotEmpty) return preferred.trim();
    return humanizeToolName(effectiveToolName);
  }

  String? displaySummary({required bool isZh}) {
    final preferred = isZh ? (summaryZh ?? summaryEn) : (summaryEn ?? summaryZh);
    if (preferred != null && preferred.trim().isNotEmpty) return preferred.trim();
    final desc = description?.replaceAll(RegExp(r'\s+'), ' ').trim();
    if (desc == null || desc.isEmpty) return null;
    return desc.length > 160 ? '${desc.substring(0, 157)}…' : desc;
  }
}

String humanizeToolName(String name) {
  final spaced = name
      .replaceAllMapped(RegExp(r'([a-z0-9])([A-Z])'), (m) => '${m[1]} ${m[2]}')
      .replaceAllMapped(RegExp(r'([A-Z]+)([A-Z][a-z])'), (m) => '${m[1]} ${m[2]}');
  final words = spaced.split(RegExp(r'[\s_\-.]+')).where((w) => w.isNotEmpty).map((w) {
    return (RegExp(r'^[A-Z0-9]+$').hasMatch(w) && w.length > 1) ? w : w.toLowerCase();
  }).toList();
  if (words.isEmpty) return name;
  words[0] = words[0][0].toUpperCase() + words[0].substring(1);
  return words.join(' ');
}
