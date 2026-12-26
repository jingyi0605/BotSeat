import type { Locale } from "./theme";
import type {
  VoiceLocalModelVoice,
  VoiceRouteKind,
  VoiceSettingsFullView,
} from "./types";

export const GEMINI_VOICE_DEFAULTS = {
  sttModel: "gemini-transcribe-live-1",
  ttsModel: "gemini-3.8-flash-tts",
  voice: "Kore",
  language: "",
} as const;

export interface SimpleVoiceOption {
  id: string;
  name: string;
  language: string;
}

const GEMINI_PRESET_IDS = [
  "Zephyr",
  "Puck",
  "Charon",
  "Kore",
  "Fenrir",
  "Leda",
  "Orus",
  "Aoede",
  "Callirrhoe",
  "Autonoe",
  "Enceladus",
  "Iapetus",
  "Umbriel",
  "Algieba",
  "Despina",
  "Erinome",
  "Algenib",
  "Rasalgethi",
  "Laomedeia",
  "Achernar",
  "Alnilam",
  "Schedar",
  "Gacrux",
  "Pulcherrima",
  "Achird",
  "Zubenelgenubi",
  "Vindemiatrix",
  "Sadachbia",
  "Sadaltager",
  "Sulafat",
] as const;

export const GEMINI_VOICE_NAMES: readonly string[] = [...GEMINI_PRESET_IDS];

export const GEMINI_VOICES: readonly SimpleVoiceOption[] = GEMINI_PRESET_IDS.map((voiceId) => ({
  id: voiceId,
  name: voiceId,
  language: "",
}));

const DEEPGRAM_AURA2_SPEAKERS = [
  "Thalia",
  "Andromeda",
  "Apollo",
  "Arcas",
  "Asteria",
  "Athena",
  "Hera",
  "Luna",
  "Orion",
  "Orpheus",
  "Perseus",
  "Zeus",
] as const;

export const DEEPGRAM_VOICES: readonly SimpleVoiceOption[] = DEEPGRAM_AURA2_SPEAKERS.map(
  (speaker) => ({
    id: `aura-2-${speaker.toLowerCase()}-en`,
    name: speaker,
    language: "en-US",
  }),
);

type KokoroRow = readonly [id: string, label: string, lang: string];

const KOKORO_TABLE: readonly KokoroRow[] = [
  ["zf_001", "Mandarin Female 01", "zh-CN"],
  ["zf_002", "Mandarin Female 02", "zh-CN"],
  ["zf_003", "Mandarin Female 03", "zh-CN"],
  ["zf_004", "Mandarin Female 04", "zh-CN"],
  ["zm_001", "Mandarin Male 01", "zh-CN"],
  ["zm_002", "Mandarin Male 02", "zh-CN"],
  ["zm_003", "Mandarin Male 03", "zh-CN"],
  ["zm_004", "Mandarin Male 04", "zh-CN"],
  ["af_maple", "US Female - Maple", "en-US"],
  ["af_sol", "US Female - Sol", "en-US"],
  ["bf_vale", "UK Female - Vale", "en-GB"],
  ["af_heart", "US Female - Heart", "en-US"],
  ["af_bella", "US Female - Bella", "en-US"],
  ["am_adam", "US Male - Adam", "en-US"],
];

export const MANAGED_KOKORO_VOICES: readonly SimpleVoiceOption[] = KOKORO_TABLE.map(
  ([id, name, language]) => ({ id, name, language }),
);

export const VALID_MANAGED_VOICE_IDS = new Set(MANAGED_KOKORO_VOICES.map((entry) => entry.id));

export interface VolcengineVoice {
  id: string;
  name: string;
  group: string;
  gender: "Female" | "Male" | "";
}

export const VOLCENGINE_VOICE_GROUPS = [
  "General",
  "Video voiceover",
  "Audiobook",
  "Roleplay",
  "Customer service",
  "Education",
  "Foreign language",
] as const;

type VolcengineCategory = (typeof VOLCENGINE_VOICE_GROUPS)[number];

export const VOLCENGINE_GROUP_ZH: Readonly<Record<string, string>> = {
  General: "通用",
  "Video voiceover": "视频配音",
  Audiobook: "有声书",
  Roleplay: "角色扮演",
  "Customer service": "客服",
  Education: "教育",
  "Foreign language": "外语",
  Current: "当前",
};

type VolcengineTuple = readonly [id: string, title: string, sex: "F" | "M"];

const VOLCENGINE_CATALOG_BY_CATEGORY: Record<VolcengineCategory, readonly VolcengineTuple[]> = {
  General: [
    ["zh_female_vv_uranus_bigtts", "Vivi 2.0", "F"],
    ["zh_female_xiaohe_uranus_bigtts", "小何 2.0", "F"],
    ["zh_male_m191_uranus_bigtts", "云舟 2.0", "M"],
    ["zh_male_taocheng_uranus_bigtts", "小天 2.0", "M"],
    ["zh_female_wenroumama_uranus_bigtts", "温柔妈妈 2.0", "F"],
    ["zh_male_naiqimengwa_uranus_bigtts", "奶气萌娃 2.0", "M"],
    ["zh_female_popo_uranus_bigtts", "婆婆 2.0", "F"],
    ["zh_female_zhixingnv_uranus_bigtts", "知性女声 2.0", "F"],
    ["zh_male_yuanboxiaoshu_uranus_bigtts", "渊博小叔 2.0", "M"],
    ["zh_male_liufei_uranus_bigtts", "刘飞 2.0", "M"],
    ["zh_female_sophie_uranus_bigtts", "魅力苏菲 2.0", "F"],
    ["zh_female_qingxinnvsheng_uranus_bigtts", "清新女声 2.0", "F"],
    ["zh_female_tianmeixiaoyuan_uranus_bigtts", "甜美小源 2.0", "F"],
    ["zh_female_tianmeitaozi_uranus_bigtts", "甜美桃子 2.0", "F"],
    ["zh_female_shuangkuaisisi_uranus_bigtts", "爽快思思 2.0", "F"],
    ["zh_female_linjianvhai_uranus_bigtts", "邻家女孩 2.0", "F"],
    ["zh_male_shaonianzixin_uranus_bigtts", "少年梓辛 2.0", "M"],
    ["zh_female_meilinvyou_uranus_bigtts", "魅力女友 2.0", "F"],
    ["zh_male_jieshuoxiaoming_uranus_bigtts", "解说小明 2.0", "M"],
    ["zh_female_tvbnv_uranus_bigtts", "TVB女声 2.0", "F"],
    ["zh_male_yizhipiannan_uranus_bigtts", "译制片男 2.0", "M"],
    ["zh_female_qiaopinv_uranus_bigtts", "俏皮女声 2.0", "F"],
    ["zh_male_linjiananhai_uranus_bigtts", "邻家男孩 2.0", "M"],
    ["zh_male_ruyaqingnian_uranus_bigtts", "儒雅青年 2.0", "M"],
    ["zh_male_wennuanahu_uranus_bigtts", "温暖阿虎 2.0", "M"],
    ["zh_female_gaolengyujie_uranus_bigtts", "高冷御姐 2.0", "F"],
    ["zh_male_aojiaobazong_uranus_bigtts", "傲娇霸总 2.0", "M"],
    ["zh_male_fanjuanqingnian_uranus_bigtts", "反卷青年 2.0", "M"],
    ["zh_female_wenroushunv_uranus_bigtts", "温柔淑女 2.0", "F"],
    ["zh_male_huolixiaoge_uranus_bigtts", "活力小哥 2.0", "M"],
    ["zh_female_mengyatou_uranus_bigtts", "萌丫头 2.0", "F"],
    ["zh_female_tiexinnvsheng_uranus_bigtts", "贴心女声 2.0", "F"],
    ["zh_female_jitangmei_uranus_bigtts", "鸡汤妹妹 2.0", "F"],
    ["zh_male_cixingjieshuonan_uranus_bigtts", "磁性解说男声 2.0", "M"],
    ["zh_male_liangsangmengzai_uranus_bigtts", "亮嗓萌仔 2.0", "M"],
    ["zh_female_kailangjiejie_uranus_bigtts", "开朗姐姐 2.0", "F"],
    ["zh_male_gaolengchenwen_uranus_bigtts", "高冷沉稳 2.0", "M"],
    ["zh_male_shenyeboke_uranus_bigtts", "深夜播客 2.0", "M"],
    ["zh_female_qinqienv_uranus_bigtts", "亲切女声 2.0", "F"],
    ["zh_male_kuailexiaodong_uranus_bigtts", "快乐小东 2.0", "M"],
    ["zh_male_kailangxuezhang_uranus_bigtts", "开朗学长 2.0", "M"],
    ["zh_male_youyoujunzi_uranus_bigtts", "悠悠君子 2.0", "M"],
    ["zh_female_wenjingmaomao_uranus_bigtts", "文静毛毛 2.0", "F"],
    ["zh_male_qingshuangnanda_uranus_bigtts", "清爽男大 2.0", "M"],
    ["zh_male_yangguangqingnian_uranus_bigtts", "阳光青年 2.0", "M"],
    ["zh_female_qingchezizi_uranus_bigtts", "清澈梓梓 2.0", "F"],
    ["zh_female_tianmeiyueyue_uranus_bigtts", "甜美悦悦 2.0", "F"],
    ["zh_male_wenrouxiaoge_uranus_bigtts", "温柔小哥 2.0", "M"],
    ["zh_female_wenrouxiaoya_uranus_bigtts", "温柔小雅 2.0", "F"],
    ["zh_male_tiancaitongsheng_uranus_bigtts", "天才童声 2.0", "M"],
    ["zh_male_guanggaojieshuo_uranus_bigtts", "广告解说 2.0", "M"],
    ["ICL_uranus_zh_female_chunchenvsheng_tob", "纯澈女生 2.0", "F"],
    ["ICL_uranus_zh_female_wenrounvshen_tob", "温柔女神 2.0", "F"],
    ["ICL_uranus_zh_female_wenrouwenya_tob", "温柔文雅 2.0", "F"],
    ["ICL_uranus_zh_female_zhixinjiejie_tob", "知心姐姐 2.0", "F"],
    ["ICL_uranus_zh_female_yuanqitianmei_tob", "元气甜妹 2.0", "F"],
    ["ICL_uranus_zh_female_zhixingwenwan_tob", "知性温婉 2.0", "F"],
    ["ICL_uranus_zh_male_huoposhuanglang_tob", "活泼爽朗 2.0", "M"],
    ["ICL_uranus_zh_male_kailangqingkuai_tob", "开朗轻快 2.0", "M"],
    ["ICL_uranus_zh_male_nuanxintitie_tob", "暖心体贴 2.0", "M"],
  ],
  "Video voiceover": [
    ["zh_male_sunwukong_uranus_bigtts", "猴哥 2.0", "M"],
    ["zh_male_dayi_uranus_bigtts", "大壹 2.0", "M"],
    ["zh_female_jitangnv_uranus_bigtts", "鸡汤女 2.0", "F"],
    ["zh_female_liuchangnv_uranus_bigtts", "流畅女声 2.0", "F"],
    ["zh_male_ruyayichen_uranus_bigtts", "儒雅逸辰 2.0", "M"],
    ["zh_female_peiqi_uranus_bigtts", "佩奇猪 2.0", "F"],
    ["zh_female_mizai_uranus_bigtts", "黑猫侦探社咪仔 2.0", "F"],
  ],
  Audiobook: [
    ["zh_female_xiaoxue_uranus_bigtts", "儿童绘本 2.0", "F"],
    ["zh_male_baqiqingshu_uranus_bigtts", "霸气青叔 2.0", "M"],
    ["zh_male_xuanyijieshuo_uranus_bigtts", "悬疑解说 2.0", "M"],
    ["zh_female_shaoergushi_uranus_bigtts", "少儿故事 2.0", "F"],
  ],
  Roleplay: [
    ["zh_female_zhishuaiyingzi_uranus_bigtts", "直率英子 2.0", "F"],
    ["zh_male_silang_uranus_bigtts", "四郎 2.0", "M"],
    ["zh_male_qingcang_uranus_bigtts", "擎苍 2.0", "M"],
    ["zh_male_xionger_uranus_bigtts", "熊二 2.0", "M"],
    ["zh_female_yingtaowanzi_uranus_bigtts", "樱桃丸子 2.0", "F"],
    ["zh_male_tangseng_uranus_bigtts", "唐僧 2.0", "M"],
    ["ICL_uranus_zh_male_shuanglangshaonian_tob", "爽朗少年 2.0", "M"],
    ["zh_female_cancan_uranus_bigtts", "知性灿灿 2.0", "F"],
    ["zh_female_sajiaoxuemei_uranus_bigtts", "撒娇学妹 2.0", "F"],
    ["zh_male_lanyinmianbao_uranus_bigtts", "懒音绵宝 2.0", "M"],
    ["zh_female_gufengshaoyu_uranus_bigtts", "古风少御 2.0", "F"],
    ["ICL_uranus_zh_female_chengshuwenrou_tob", "成熟温柔 2.0", "F"],
    ["ICL_uranus_zh_male_wenrunxuezhe_tob", "温润学者 2.0", "M"],
  ],
  "Customer service": [
    ["zh_female_kefunvsheng_uranus_bigtts", "暖阳女声 2.0", "F"],
    ["ICL_uranus_zh_female_kefuwanjun_tob", "客服婉君 2.0", "F"],
    ["ICL_uranus_zh_female_yingxiaokefu_v2_tob", "营销小楠 2.0", "F"],
    ["ICL_uranus_zh_female_guaiqiaokeer_tob", "乖巧可儿 2.0", "F"],
    ["ICL_uranus_zh_female_kailangtingting_tob", "开朗婷婷 2.0", "F"],
    ["ICL_uranus_zh_female_lixingyuanzi_tob", "理性圆子 2.0", "F"],
    ["ICL_uranus_zh_female_nuanxinqianqian_tob", "暖心茜茜 2.0", "F"],
    ["ICL_uranus_zh_male_chenwenmingzai_tob", "沉稳明仔 2.0", "M"],
    ["ICL_uranus_zh_male_qingxinbobo_tob", "清新波波 2.0", "M"],
    ["ICL_uranus_zh_male_qinqiexiaozhuo_tob", "亲切小卓 2.0", "M"],
    ["ICL_uranus_zh_male_shuanglangxiaoyang_tob", "爽朗小阳 2.0", "M"],
    ["ICL_uranus_zh_male_yangguangyangyang_tob", "阳光洋洋 2.0", "M"],
    ["ICL_uranus_zh_male_qingxinmumu_tob", "清新沐沐 2.0", "M"],
    ["ICL_uranus_zh_female_wenwanshanshan_tob", "温婉珊珊 2.0", "F"],
    ["ICL_uranus_zh_female_reqingaina_tob", "热情艾娜 2.0", "F"],
    ["ICL_uranus_zh_female_qingyingduoduo_tob", "轻盈朵朵 2.0", "F"],
  ],
  Education: [["zh_female_yingyujiaoxue_uranus_bigtts", "Tina老师 2.0", "F"]],
  "Foreign language": [
    ["en_male_tim_uranus_bigtts", "Tim", "M"],
    ["en_female_dacey_uranus_bigtts", "Dacey", "F"],
    ["en_female_stokie_uranus_bigtts", "Stokie", "F"],
    ["ICL_uranus_en_female_charlie_tob", "Charlie 2.0", "F"],
    ["ICL_uranus_en_male_ethan_tob", "Ethan 2.0", "M"],
    ["ICL_uranus_en_male_noah_tob", "Noah 2.0", "M"],
  ],
};

function buildVolcengineCatalog(): readonly VolcengineVoice[] {
  const catalog: VolcengineVoice[] = [];
  for (const category of VOLCENGINE_VOICE_GROUPS) {
    for (const [id, title, sex] of VOLCENGINE_CATALOG_BY_CATEGORY[category]) {
      catalog.push({
        id,
        name: title,
        group: category,
        gender: sex === "F" ? "Female" : "Male",
      });
    }
  }
  return catalog;
}

export const VOLCENGINE_VOICES: readonly VolcengineVoice[] = buildVolcengineCatalog();

const ZH_DISPLAY_LABELS: Readonly<Record<string, string>> = {
  Zephyr: "西风 · 明快女声",
  Puck: "帕克 · 灵动男声",
  Charon: "卡戎 · 播报男声",
  Kore: "科蕾 · 干练女声",
  Fenrir: "芬里尔 · 昂扬男声",
  Leda: "莱达 · 活力女声",
  Orus: "奥鲁斯 · 沉着男声",
  Aoede: "奥伊黛 · 舒展女声",
  Callirrhoe: "卡莉罗 · 自然女声",
  Autonoe: "奥托诺伊 · 朗润女声",
  Enceladus: "恩塞拉多斯 · 轻柔男声",
  Iapetus: "伊阿佩托斯 · 清朗男声",
  Umbriel: "安布里尔 · 温和男声",
  Algieba: "阿尔吉巴 · 顺滑男声",
  Despina: "德斯皮娜 · 柔润女声",
  Erinome: "埃里诺梅 · 清晰女声",
  Algenib: "阿尔吉尼布 · 磁性沙哑男声",
  Rasalgethi: "拉萨盖蒂 · 解说男声",
  Laomedeia: "拉奥梅狄娅 · 轻快女声",
  Achernar: "阿切纳 · 柔和女声",
  Alnilam: "阿尔尼拉姆 · 笃定男声",
  Schedar: "舍达尔 · 稳健男声",
  Gacrux: "加克鲁斯 · 醇熟女声",
  Pulcherrima: "普尔切里玛 · 爽朗女声",
  Achird: "阿奇尔德 · 友善男声",
  Zubenelgenubi: "祖本内尔格努比 · 轻松男声",
  Vindemiatrix: "温德米亚特里克斯 · 温婉女声",
  Sadachbia: "萨达克比亚 · 欢快男声",
  Sadaltager: "萨达尔塔格 · 儒雅男声",
  Sulafat: "苏拉法特 · 暖声女声",

  "aura-2-thalia-en": "塔莉娅 · 亮丽女声",
  "aura-2-andromeda-en": "安德洛梅达 · 舒缓女声",
  "aura-2-apollo-en": "阿波罗 · 朗逸男声",
  "aura-2-arcas-en": "阿尔卡斯 · 自然男声",
  "aura-2-asteria-en": "阿斯特里娅 · 干练女声",
  "aura-2-athena-en": "雅典娜 · 知性女声",
  "aura-2-hera-en": "赫拉 · 温厚女声",
  "aura-2-luna-en": "露娜 · 亲和女声",
  "aura-2-orion-en": "奥里昂 · 斯文男声",
  "aura-2-orpheus-en": "俄耳甫斯 · 沉稳男声",
  "aura-2-perseus-en": "珀尔修斯 · 清晰男声",
  "aura-2-zeus-en": "宙斯 · 浑厚男声",

  zf_001: "中文女声 01",
  zf_002: "中文女声 02",
  zf_003: "中文女声 03",
  zf_004: "中文女声 04",
  zm_001: "中文男声 01",
  zm_002: "中文男声 02",
  zm_003: "中文男声 03",
  zm_004: "中文男声 04",
  af_maple: "枫叶（美式女声）",
  af_sol: "索尔（美式女声）",
  bf_vale: "薇尔（英式女声）",
  af_heart: "心语（美式女声）",
  af_bella: "贝拉（美式女声）",
  am_adam: "亚当（美式男声）",

  zh_female_vv_uranus_bigtts: "薇薇 2.0",
  zh_female_yingyujiaoxue_uranus_bigtts: "蒂娜老师 2.0",
  en_male_tim_uranus_bigtts: "蒂姆",
  en_female_dacey_uranus_bigtts: "黛西",
  en_female_stokie_uranus_bigtts: "斯托基",
  ICL_uranus_en_female_charlie_tob: "查莉 2.0",
  ICL_uranus_en_male_ethan_tob: "伊森 2.0",
  ICL_uranus_en_male_noah_tob: "诺亚 2.0",
};

interface NamedVoice {
  id: string;
  name: string;
}

const isZh = (locale: Locale): boolean => locale === "zh-CN";

export function voiceName(entry: NamedVoice, locale: Locale): string {
  if (isZh(locale)) {
    const localized = ZH_DISPLAY_LABELS[entry.id];
    if (localized !== undefined) return localized;
  }
  return entry.name;
}

export function voiceOptionLabel(
  entry: SimpleVoiceOption | VoiceLocalModelVoice,
  locale: Locale,
): string {
  const display = voiceName(entry, locale);
  if (isZh(locale) || entry.id === entry.name) {
    return display;
  }
  return `${entry.name} (${entry.id})`;
}

export function defaultVoiceLabel(
  prefix: string,
  entry: NamedVoice | undefined,
  locale: Locale,
): string {
  if (!entry) return prefix;
  const resolved = voiceName(entry, locale);
  return isZh(locale) ? `${prefix}（${resolved}）` : `${prefix} (${resolved})`;
}

export function volcengineVoiceLabel(entry: VolcengineVoice, locale: Locale): string {
  const baseName = voiceName(entry, locale);
  if (!entry.gender) return baseName;
  const tag = isZh(locale) ? (entry.gender === "Male" ? "男声" : "女声") : entry.gender;
  return `${baseName} · ${tag}`;
}

export interface BotVoicePickerState {
  hidden: boolean;
  ttsKind: VoiceRouteKind;
  defaultVoiceId: string;
}

const FALLBACK_VOICE_IDS: Record<VoiceRouteKind, string> = {
  volcengine: "zh_female_vv_uranus_bigtts",
  deepgram: "aura-2-thalia-en",
  gemini: GEMINI_VOICE_DEFAULTS.voice,
  managed: "zf_001",
  compatible: "default",
};

export function resolveBotVoicePickerState(settings: VoiceSettingsFullView): BotVoicePickerState {
  if (settings.workspaceScope === "enterprise") {
    return { hidden: true, ttsKind: "volcengine", defaultVoiceId: "" };
  }
  const providerFallback: VoiceRouteKind =
    settings.defaultProvider === "deepgram" ? "deepgram" : "volcengine";
  const activeKind: VoiceRouteKind =
    settings.effectiveRoute?.tts.kind ?? settings.routing?.tts.kind ?? providerFallback;
  const legacyVoice = activeKind === "gemini" ? "" : settings.voice;
  const resolvedDefault =
    settings.effectiveRoute?.tts.voice ||
    settings.routing?.tts.voice ||
    legacyVoice ||
    FALLBACK_VOICE_IDS[activeKind];

  return {
    hidden: false,
    ttsKind: activeKind,
    defaultVoiceId: resolvedDefault,
  };
}
