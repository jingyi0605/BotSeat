import 'package:botseat_mobile/design_system/design_system.dart';
import 'package:flutter/widgets.dart';
import 'package:flutter_svg/flutter_svg.dart';

/// Directory holding the bundled provider SVG marks (mirrors `apps/desktop/src/assets/provider-icons`).
const String providerIconAssetDir = 'assets/provider-icons';

/// Bundled provider icon key -> SVG asset filename. Keep in sync with `apps/desktop/src/assets/provider-icons`.
const Map<String, String> bundledProviderIcons = <String, String>{
  'ai302-color': 'ai302-color.svg',
  'aihubmix-color': 'aihubmix-color.svg',
  'anthropic': 'anthropic.svg',
  'apple': 'apple.svg',
  'baiducloud-color': 'baiducloud-color.svg',
  'cherryin-color': 'cherryin-color.svg',
  'claude-color': 'claude-color.svg',
  'deepseek-color': 'deepseek-color.svg',
  'fireworks-color': 'fireworks-color.svg',
  'gemini-color': 'gemini-color.svg',
  'generic-anthropic-messages': 'generic-anthropic-messages.svg',
  'generic-openai-chat': 'generic-openai-chat.svg',
  'generic-openai-responses': 'generic-openai-responses.svg',
  'groq': 'groq.svg',
  'huaweicloud-color': 'huaweicloud-color.svg',
  'kimi': 'kimi.svg',
  'llama-cpp': 'llama-cpp.svg',
  'lmstudio': 'lmstudio.svg',
  'localai': 'localai.svg',
  'longcat': 'longcat.svg',
  'magpie': 'magpie.svg',
  'minimax-color': 'minimax-color.svg',
  'mistral-color': 'mistral-color.svg',
  'modelscope-color': 'modelscope-color.svg',
  'nousresearch': 'nousresearch.svg',
  'nvidia-color': 'nvidia-color.svg',
  'ollama': 'ollama.svg',
  'omlx': 'omlx.svg',
  'openai': 'openai.svg',
  'opencode': 'opencode.svg',
  'openrouter': 'openrouter.svg',
  'pipellm-color': 'pipellm-color.svg',
  'qwen-color': 'qwen-color.svg',
  'siliconcloud-color': 'siliconcloud-color.svg',
  'stepfun-color': 'stepfun-color.svg',
  'tencentcloud-color': 'tencentcloud-color.svg',
  'together-color': 'together-color.svg',
  'vllm-color': 'vllm-color.svg',
  'volcengine-color': 'volcengine-color.svg',
  'xai': 'xai.svg',
  'xiaomimimo': 'xiaomimimo.svg',
  'zai': 'zai.svg',
  'zhipu-color': 'zhipu-color.svg',
};

/// Canonical provider/preset ID -> icon key mapping, matching `crates/botseat-core/src/inference/presets.rs`.
const Map<String, String> providerIdToIcon = <String, String>{
  // Built-in chat providers
  'openai-codex': 'openai',
  'claude-code': 'claude-color',
  'google-ai-ultra': 'gemini-color',
  'openai': 'openai',
  'anthropic': 'anthropic',
  'openrouter': 'openrouter',
  'opencode': 'opencode',

  // Vendor presets
  'deepseek-api': 'deepseek-color',
  'gemini-api': 'gemini-color',
  'xai-api': 'xai',
  'mistral-api': 'mistral-color',
  'moonshot-api': 'kimi',
  'moonshot-cn-api': 'kimi',
  'zhipu-api': 'zhipu-color',
  'zai-api': 'zai',
  'minimax-api': 'minimax-color',
  'minimax-cn-api': 'minimax-color',
  'stepfun-api': 'stepfun-color',
  'stepfun-cn-api': 'stepfun-color',
  'xiaomi-api': 'xiaomimimo',
  'longcat-api': 'longcat',
  'qwen-intl-api': 'qwen-color',
  'qwen-cn-api': 'qwen-color',
  'groq-api': 'groq',

  // Cloud presets
  'baidu-qianfan-api': 'baiducloud-color',
  'tencent-tokenhub-api': 'tencentcloud-color',
  'tencent-tokenhub-intl-api': 'tencentcloud-color',
  'huawei-maas-api': 'huaweicloud-color',
  'volcengine-ark-api': 'volcengine-color',
  'together-api': 'together-color',
  'fireworks-api': 'fireworks-color',
  'siliconflow-cn-api': 'siliconcloud-color',
  'siliconflow-intl-api': 'siliconcloud-color',
  'nvidia-nim-api': 'nvidia-color',
  'modelscope-api': 'modelscope-color',
  'ollama-cloud-api': 'ollama',
  'nous-api': 'nousresearch',

  // Relay presets
  'aihubmix-api': 'aihubmix-color',
  'pipellm-api': 'pipellm-color',
  '302ai-api': 'ai302-color',
  'cherryin-api': 'cherryin-color',
  'opencode-go-api': 'opencode',

  // Local presets
  'magpie-local': 'magpie',
  'ollama-local': 'ollama',
  'lmstudio-local': 'lmstudio',
  'mlx-lm-local': 'apple',
  'omlx-local': 'omlx',
  'llama-cpp-local': 'llama-cpp',
  'localai-local': 'localai',
  'vllm-local': 'vllm-color',

  // Short aliases used by preview fixtures and legacy snapshots
  'claude': 'claude-color',
  'deepseek': 'deepseek-color',
  'google': 'gemini-color',
  'gemini': 'gemini-color',
  'google-gemini': 'gemini-color',
  'xai': 'xai',
  'mistral': 'mistral-color',
  'moonshot': 'kimi',
  'kimi': 'kimi',
  'zhipu': 'zhipu-color',
  'glm': 'zhipu-color',
  'zai': 'zai',
  'minimax': 'minimax-color',
  'stepfun': 'stepfun-color',
  'xiaomi': 'xiaomimimo',
  'xiaomimimo': 'xiaomimimo',
  'longcat': 'longcat',
  'qwen': 'qwen-color',
  'dashscope': 'qwen-color',
  'groq': 'groq',
  'baidu': 'baiducloud-color',
  'qianfan': 'baiducloud-color',
  'tencent': 'tencentcloud-color',
  'huawei': 'huaweicloud-color',
  'volcengine': 'volcengine-color',
  'ark': 'volcengine-color',
  'doubao': 'volcengine-color',
  'together': 'together-color',
  'fireworks': 'fireworks-color',
  'siliconflow': 'siliconcloud-color',
  'siliconcloud': 'siliconcloud-color',
  'nvidia': 'nvidia-color',
  'modelscope': 'modelscope-color',
  'ollama': 'ollama',
  'nous': 'nousresearch',
  'nousresearch': 'nousresearch',
  'aihubmix': 'aihubmix-color',
  'pipellm': 'pipellm-color',
  '302ai': 'ai302-color',
  'ai302': 'ai302-color',
  'cherryin': 'cherryin-color',
  'magpie': 'magpie',
  'lmstudio': 'lmstudio',
  'mlx': 'apple',
  'mlx-lm': 'apple',
  'omlx': 'omlx',
  'llama-cpp': 'llama-cpp',
  'localai': 'localai',
  'vllm': 'vllm-color',
};

final RegExp _uuidHex32Re = RegExp(r'^[0-9a-f]{32}$');
const Set<String> _legacyProtocolSuffixes = <String>{'chat', 'responses', 'anthropic'};

/// Mirrors `provider_template_id` in `crates/botseat-core/src/inference/presets.rs`:
/// strips `.{32-hex-uuid}` profile suffixes and legacy `-chat`/`-responses`/`-anthropic` suffixes.
String normalizeProviderTemplateId(String rawId) {
  final id = rawId.trim().toLowerCase();
  if (id.isEmpty) return '';

  final dotIdx = id.lastIndexOf('.');
  if (dotIdx > 0 && dotIdx < id.length - 1) {
    final key = id.substring(0, dotIdx);
    final suffix = id.substring(dotIdx + 1);
    if (suffix.length == 32 &&
        _uuidHex32Re.hasMatch(suffix) &&
        (providerIdToIcon.containsKey(key) || bundledProviderIcons.containsKey(key))) {
      return key;
    }
  }

  final dashIdx = id.lastIndexOf('-');
  if (dashIdx > 0 && dashIdx < id.length - 1) {
    final key = id.substring(0, dashIdx);
    final suffix = id.substring(dashIdx + 1);
    if (_legacyProtocolSuffixes.contains(suffix) &&
        (providerIdToIcon.containsKey(key) || bundledProviderIcons.containsKey(key))) {
      return key;
    }
  }

  return id;
}

/// Mirrors `generic_icon_for_api` in `crates/botseat-core/src/inference/presets.rs`.
String? genericIconForApiFormat(String? apiFormat) {
  switch (apiFormat?.trim().toLowerCase()) {
    case 'openai-completions':
      return 'generic-openai-chat';
    case 'openai-responses':
    case 'openai-codex-responses':
      return 'generic-openai-responses';
    case 'anthropic-messages':
      return 'generic-anthropic-messages';
    case 'google-generative-ai':
    case 'google-interactions':
      return 'gemini-color';
    default:
      return null;
  }
}

/// Infers a provider icon key from a model identifier/display name when no explicit provider is known.
String? inferProviderIconFromModel(String? model) {
  final raw = model?.trim().toLowerCase() ?? '';
  if (raw.isEmpty || raw == '未配置' || raw == '—') return null;

  // Handle `provider/model` prefixes (e.g. `openrouter/free`, `openai/gpt-oss-20b`, `Qwen/Qwen3-8B`).
  final slash = raw.indexOf('/');
  if (slash > 0) {
    final prefix = raw.substring(0, slash);
    final fromPrefix = _lookupIdOrIcon(prefix);
    if (fromPrefix != null) return fromPrefix;
  }

  if (raw.contains('claude')) return 'claude-color';
  if (raw.contains('gpt') || raw.contains('chatgpt') || RegExp(r'(^|[/:\-_ ])o[134]([-_ ]|$)').hasMatch(raw)) {
    return 'openai';
  }
  if (raw.contains('gemini') || raw.contains('gemma')) return 'gemini-color';
  if (raw.contains('deepseek')) return 'deepseek-color';
  if (raw.contains('qwen') || raw.contains('qwq')) return 'qwen-color';
  if (raw.contains('glm')) return 'zhipu-color';
  if (raw.contains('kimi') || raw.contains('moonshot')) return 'kimi';
  if (raw.contains('doubao')) return 'volcengine-color';
  if (raw.contains('minimax') || raw.contains('abab')) return 'minimax-color';
  if (raw.contains('grok')) return 'xai';
  if (raw.contains('mistral') || raw.contains('mixtral') || raw.contains('codestral')) return 'mistral-color';
  if (raw.contains('step-')) return 'stepfun-color';
  if (raw.contains('mimo')) return 'xiaomimimo';
  if (raw.contains('longcat')) return 'longcat';
  if (raw.contains('ollama')) return 'ollama';
  return null;
}

/// Infers a human-readable provider display name from a model string when no provider record is present.
String? inferProviderNameFromModel(String? model) {
  final icon = inferProviderIconFromModel(model);
  switch (icon) {
    case 'claude-color':
    case 'anthropic':
      return 'Anthropic';
    case 'openai':
      return 'OpenAI';
    case 'gemini-color':
      return 'Google';
    case 'deepseek-color':
      return 'DeepSeek';
    case 'qwen-color':
      return 'Qwen';
    case 'zhipu-color':
      return 'Zhipu';
    case 'kimi':
      return 'Moonshot';
    case 'volcengine-color':
      return 'Volcengine';
    case 'minimax-color':
      return 'MiniMax';
    case 'xai':
      return 'xAI';
    case 'mistral-color':
      return 'Mistral';
    case 'stepfun-color':
      return 'StepFun';
    case 'ollama':
      return 'Ollama';
    case 'openrouter':
      return 'OpenRouter';
    default:
      return null;
  }
}

String? _lookupIdOrIcon(String? raw) {
  if (raw == null) return null;
  final normalized = normalizeProviderTemplateId(raw);
  if (normalized.isEmpty) return null;
  final byId = providerIdToIcon[normalized];
  if (byId != null && bundledProviderIcons.containsKey(byId)) return byId;
  if (bundledProviderIcons.containsKey(normalized)) return normalized;
  return null;
}

String? _lookupDisplayName(String? rawName) {
  final n = rawName?.trim().toLowerCase() ?? '';
  if (n.isEmpty || n == '—') return null;

  final direct = _lookupIdOrIcon(n.replaceAll(' ', '-'));
  if (direct != null) return direct;

  if (n.contains('claude')) return 'claude-color';
  if (n.contains('anthropic')) return 'anthropic';
  if (n.contains('openrouter')) return 'openrouter';
  if (n.contains('opencode')) return 'opencode';
  if (n.contains('openai') && !n.contains('compatible')) return 'openai';
  if (n.contains('chatgpt')) return 'openai';
  if (n.contains('deepseek') || n.contains('深度求索')) return 'deepseek-color';
  if (n.contains('gemini') || n.contains('google')) return 'gemini-color';
  if (n.contains('volcengine') || n.contains('火山') || n.contains('豆包') || n.contains('方舟')) {
    return 'volcengine-color';
  }
  if (n.contains('qwen') || n.contains('通义') || n.contains('千问') || n.contains('dashscope') || n.contains('百炼')) {
    return 'qwen-color';
  }
  if (n.contains('zhipu') || n.contains('智谱') || n.contains('glm') || n.contains('bigmodel')) {
    return 'zhipu-color';
  }
  if (n == 'z.ai' || n.contains('z.ai')) return 'zai';
  if (n.contains('moonshot') || n.contains('kimi') || n.contains('月之暗面')) return 'kimi';
  if (n.contains('minimax')) return 'minimax-color';
  if (n.contains('stepfun') || n.contains('阶跃')) return 'stepfun-color';
  if (n.contains('siliconflow') || n.contains('siliconcloud') || n.contains('硅基')) return 'siliconcloud-color';
  if (n.contains('baidu') || n.contains('百度') || n.contains('千帆') || n.contains('qianfan')) {
    return 'baiducloud-color';
  }
  if (n.contains('tencent') || n.contains('腾讯') || n.contains('tokenhub')) return 'tencentcloud-color';
  if (n.contains('huawei') || n.contains('华为')) return 'huaweicloud-color';
  if (n.contains('modelscope') || n.contains('魔搭')) return 'modelscope-color';
  if (n.contains('mistral')) return 'mistral-color';
  if (n.contains('groq')) return 'groq';
  if (n == 'xai' || n.contains('xai') || n.contains('grok')) return 'xai';
  if (n.contains('together')) return 'together-color';
  if (n.contains('fireworks')) return 'fireworks-color';
  if (n.contains('nvidia')) return 'nvidia-color';
  if (n.contains('aihubmix')) return 'aihubmix-color';
  if (n.contains('pipellm')) return 'pipellm-color';
  if (n.contains('302.ai') || n.contains('302ai')) return 'ai302-color';
  if (n.contains('cherry')) return 'cherryin-color';
  if (n.contains('xiaomi') || n.contains('小米') || n.contains('mimo')) return 'xiaomimimo';
  if (n.contains('longcat')) return 'longcat';
  if (n.contains('nous')) return 'nousresearch';
  if (n.contains('ollama')) return 'ollama';
  if (n.contains('lm studio') || n.contains('lmstudio')) return 'lmstudio';
  if (n.contains('omlx')) return 'omlx';
  if (n.contains('mlx')) return 'apple';
  if (n.contains('llama.cpp') || n.contains('llama-cpp')) return 'llama-cpp';
  if (n.contains('localai')) return 'localai';
  if (n.contains('vllm')) return 'vllm-color';
  if (n.contains('magpie')) return 'magpie';
  return null;
}

/// Resolves the bundled provider icon key (without `.svg`) using the same precedence as desktop:
/// 1. Explicit server `icon` key (e.g. `deepseek-color`, `openai`, `generic-openai-chat`)
/// 2. Canonical `presetId` or `providerId` (handling UUID profile suffixes and legacy protocol suffixes)
/// 3. Known provider display `name`
/// 4. Model name/id heuristic when provider metadata is absent
/// 5. Generic protocol icon from `apiFormat`
/// Returns `null` for completely unknown providers so callers render a neutral fallback icon.
String? resolveProviderIcon({
  String? icon,
  String? providerId,
  String? presetId,
  String? name,
  String? apiFormat,
  String? model,
}) {
  final explicit = icon?.trim().toLowerCase();
  if (explicit != null && explicit.isNotEmpty && bundledProviderIcons.containsKey(explicit)) {
    return explicit;
  }

  final fromPreset = _lookupIdOrIcon(presetId);
  if (fromPreset != null) return fromPreset;

  final fromId = _lookupIdOrIcon(providerId);
  if (fromId != null) return fromId;

  final fromName = _lookupDisplayName(name);
  if (fromName != null) return fromName;

  final fromModel = inferProviderIconFromModel(model);
  if (fromModel != null) return fromModel;

  return genericIconForApiFormat(apiFormat);
}

/// Returns the bundled asset path for an icon key (or `null` when unknown).
String? providerIconAssetPath(String? iconKey) {
  if (iconKey == null) return null;
  final file = bundledProviderIcons[iconKey];
  return file == null ? null : '$providerIconAssetDir/$file';
}

/// Desktop rule (`ProviderIcon.tsx`): `-color` icons render in full color; monochrome marks tint with foreground.
bool isColorProviderIcon(String iconKey) => iconKey.endsWith('-color');

/// Renders a provider brand mark inside a clean rounded surface tile, matching desktop's `ProviderIcon`.
/// Unknown providers render a neutral icon (never a colored letter monogram).
class ProviderLogo extends StatelessWidget {
  const ProviderLogo({
    super.key,
    this.icon,
    this.providerId,
    this.presetId,
    this.name,
    this.apiFormat,
    this.model,
    this.size = 28,
    this.local = false,
  });

  final String? icon;
  final String? providerId;
  final String? presetId;
  final String? name;
  final String? apiFormat;
  final String? model;
  final double size;
  final bool local;

  @override
  Widget build(BuildContext context) {
    final p = BotSeatTheme.of(context).palette;
    final iconKey = resolveProviderIcon(
      icon: icon,
      providerId: providerId,
      presetId: presetId,
      name: name,
      apiFormat: apiFormat,
      model: model,
    );
    final assetPath = providerIconAssetPath(iconKey);
    final iconSize = size * 0.62;

    Widget glyph;
    if (iconKey != null && assetPath != null) {
      glyph = SvgPicture.asset(
        assetPath,
        key: ValueKey<String>('provider-logo-svg-$iconKey'),
        width: iconSize,
        height: iconSize,
        fit: BoxFit.contain,
        colorFilter: isColorProviderIcon(iconKey) ? null : ColorFilter.mode(p.text, BlendMode.srcIn),
        placeholderBuilder: (_) => _neutralFallback(p),
        errorBuilder: (_, __, ___) => _neutralFallback(p),
      );
    } else {
      glyph = _neutralFallback(p);
    }

    return Container(
      width: size,
      height: size,
      alignment: Alignment.center,
      decoration: BoxDecoration(
        color: p.surface,
        borderRadius: BorderRadius.circular(size * 0.26),
        border: Border.all(color: p.settingsBorder, width: 0.5),
      ),
      child: glyph,
    );
  }

  Widget _neutralFallback(BotSeatPalette p) {
    return Icon(
      local ? BotSeatIcons.cpu : BotSeatIcons.grid,
      key: const ValueKey<String>('provider-logo-fallback'),
      size: size * 0.50,
      color: p.muted,
    );
  }
}
