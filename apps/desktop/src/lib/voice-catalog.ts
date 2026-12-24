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

export const GEMINI_VOICE_NAMES: readonly string[] = [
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
];

export interface SimpleVoiceOption {
  id: string;
  name: string;
  language: string;
}

export const GEMINI_VOICES: readonly SimpleVoiceOption[] = GEMINI_VOICE_NAMES.map((name) => ({
  id: name,
  name,
  language: "",
}));

export const DEEPGRAM_VOICES: readonly SimpleVoiceOption[] = [
  { id: "aura-2-thalia-en", name: "Thalia", language: "en-US" },
  { id: "aura-2-andromeda-en", name: "Andromeda", language: "en-US" },
  { id: "aura-2-apollo-en", name: "Apollo", language: "en-US" },
  { id: "aura-2-arcas-en", name: "Arcas", language: "en-US" },
  { id: "aura-2-asteria-en", name: "Asteria", language: "en-US" },
  { id: "aura-2-athena-en", name: "Athena", language: "en-US" },
  { id: "aura-2-hera-en", name: "Hera", language: "en-US" },
  { id: "aura-2-luna-en", name: "Luna", language: "en-US" },
  { id: "aura-2-orion-en", name: "Orion", language: "en-US" },
  { id: "aura-2-orpheus-en", name: "Orpheus", language: "en-US" },
  { id: "aura-2-perseus-en", name: "Perseus", language: "en-US" },
  { id: "aura-2-zeus-en", name: "Zeus", language: "en-US" },
];

export const MANAGED_KOKORO_VOICES: readonly SimpleVoiceOption[] = [
  { id: "zf_001", name: "Chinese Female 001", language: "zh-CN" },
  { id: "zf_002", name: "Chinese Female 002", language: "zh-CN" },
  { id: "zf_003", name: "Chinese Female 003", language: "zh-CN" },
  { id: "zf_004", name: "Chinese Female 004", language: "zh-CN" },
  { id: "zm_001", name: "Chinese Male 001", language: "zh-CN" },
  { id: "zm_002", name: "Chinese Male 002", language: "zh-CN" },
  { id: "zm_003", name: "Chinese Male 003", language: "zh-CN" },
  { id: "zm_004", name: "Chinese Male 004", language: "zh-CN" },
  { id: "af_maple", name: "English Female (Maple)", language: "en-US" },
  { id: "af_sol", name: "English Female (Sol)", language: "en-US" },
  { id: "bf_vale", name: "British Female (Vale)", language: "en-GB" },
  { id: "af_heart", name: "English Female (Heart)", language: "en-US" },
  { id: "af_bella", name: "English Female (Bella)", language: "en-US" },
  { id: "am_adam", name: "English Male (Adam)", language: "en-US" },
];

export const VALID_MANAGED_VOICE_IDS = new Set(MANAGED_KOKORO_VOICES.map((v) => v.id));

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

export const VOLCENGINE_VOICES: readonly VolcengineVoice[] = [
  { id: "zh_female_vv_uranus_bigtts", name: "Vivi 2.0", group: "General", gender: "Female" },
  { id: "zh_female_xiaohe_uranus_bigtts", name: "小何 2.0", group: "General", gender: "Female" },
  { id: "zh_male_m191_uranus_bigtts", name: "云舟 2.0", group: "General", gender: "Male" },
  { id: "zh_male_taocheng_uranus_bigtts", name: "小天 2.0", group: "General", gender: "Male" },
  { id: "zh_male_sunwukong_uranus_bigtts", name: "猴哥 2.0", group: "Video voiceover", gender: "Male" },
  { id: "zh_female_xiaoxue_uranus_bigtts", name: "儿童绘本 2.0", group: "Audiobook", gender: "Female" },
  { id: "zh_male_dayi_uranus_bigtts", name: "大壹 2.0", group: "Video voiceover", gender: "Male" },
  { id: "zh_female_jitangnv_uranus_bigtts", name: "鸡汤女 2.0", group: "Video voiceover", gender: "Female" },
  { id: "zh_female_liuchangnv_uranus_bigtts", name: "流畅女声 2.0", group: "Video voiceover", gender: "Female" },
  { id: "zh_male_ruyayichen_uranus_bigtts", name: "儒雅逸辰 2.0", group: "Video voiceover", gender: "Male" },
  { id: "zh_female_wenroumama_uranus_bigtts", name: "温柔妈妈 2.0", group: "General", gender: "Female" },
  { id: "zh_female_zhishuaiyingzi_uranus_bigtts", name: "直率英子 2.0", group: "Roleplay", gender: "Female" },
  { id: "zh_male_silang_uranus_bigtts", name: "四郎 2.0", group: "Roleplay", gender: "Male" },
  { id: "zh_male_qingcang_uranus_bigtts", name: "擎苍 2.0", group: "Roleplay", gender: "Male" },
  { id: "zh_male_xionger_uranus_bigtts", name: "熊二 2.0", group: "Roleplay", gender: "Male" },
  { id: "zh_female_yingtaowanzi_uranus_bigtts", name: "樱桃丸子 2.0", group: "Roleplay", gender: "Female" },
  { id: "zh_male_naiqimengwa_uranus_bigtts", name: "奶气萌娃 2.0", group: "General", gender: "Male" },
  { id: "zh_female_popo_uranus_bigtts", name: "婆婆 2.0", group: "General", gender: "Female" },
  { id: "zh_male_baqiqingshu_uranus_bigtts", name: "霸气青叔 2.0", group: "Audiobook", gender: "Male" },
  { id: "zh_male_tangseng_uranus_bigtts", name: "唐僧 2.0", group: "Roleplay", gender: "Male" },
  { id: "zh_female_zhixingnv_uranus_bigtts", name: "知性女声 2.0", group: "General", gender: "Female" },
  { id: "zh_male_yuanboxiaoshu_uranus_bigtts", name: "渊博小叔 2.0", group: "General", gender: "Male" },
  { id: "ICL_uranus_zh_male_shuanglangshaonian_tob", name: "爽朗少年 2.0", group: "Roleplay", gender: "Male" },
  { id: "zh_male_liufei_uranus_bigtts", name: "刘飞 2.0", group: "General", gender: "Male" },
  { id: "zh_female_sophie_uranus_bigtts", name: "魅力苏菲 2.0", group: "General", gender: "Female" },
  { id: "zh_female_qingxinnvsheng_uranus_bigtts", name: "清新女声 2.0", group: "General", gender: "Female" },
  { id: "zh_female_cancan_uranus_bigtts", name: "知性灿灿 2.0", group: "Roleplay", gender: "Female" },
  { id: "zh_female_sajiaoxuemei_uranus_bigtts", name: "撒娇学妹 2.0", group: "Roleplay", gender: "Female" },
  { id: "zh_female_tianmeixiaoyuan_uranus_bigtts", name: "甜美小源 2.0", group: "General", gender: "Female" },
  { id: "zh_female_tianmeitaozi_uranus_bigtts", name: "甜美桃子 2.0", group: "General", gender: "Female" },
  { id: "zh_female_shuangkuaisisi_uranus_bigtts", name: "爽快思思 2.0", group: "General", gender: "Female" },
  { id: "zh_female_peiqi_uranus_bigtts", name: "佩奇猪 2.0", group: "Video voiceover", gender: "Female" },
  { id: "zh_female_linjianvhai_uranus_bigtts", name: "邻家女孩 2.0", group: "General", gender: "Female" },
  { id: "zh_male_shaonianzixin_uranus_bigtts", name: "少年梓辛 2.0", group: "General", gender: "Male" },
  { id: "zh_female_yingyujiaoxue_uranus_bigtts", name: "Tina老师 2.0", group: "Education", gender: "Female" },
  { id: "zh_female_kefunvsheng_uranus_bigtts", name: "暖阳女声 2.0", group: "Customer service", gender: "Female" },
  { id: "zh_female_mizai_uranus_bigtts", name: "黑猫侦探社咪仔 2.0", group: "Video voiceover", gender: "Female" },
  { id: "zh_female_meilinvyou_uranus_bigtts", name: "魅力女友 2.0", group: "General", gender: "Female" },
  { id: "en_male_tim_uranus_bigtts", name: "Tim", group: "Foreign language", gender: "Male" },
  { id: "en_female_dacey_uranus_bigtts", name: "Dacey", group: "Foreign language", gender: "Female" },
  { id: "en_female_stokie_uranus_bigtts", name: "Stokie", group: "Foreign language", gender: "Female" },
  { id: "zh_male_jieshuoxiaoming_uranus_bigtts", name: "解说小明 2.0", group: "General", gender: "Male" },
  { id: "zh_female_tvbnv_uranus_bigtts", name: "TVB女声 2.0", group: "General", gender: "Female" },
  { id: "zh_male_yizhipiannan_uranus_bigtts", name: "译制片男 2.0", group: "General", gender: "Male" },
  { id: "zh_female_qiaopinv_uranus_bigtts", name: "俏皮女声 2.0", group: "General", gender: "Female" },
  { id: "zh_male_linjiananhai_uranus_bigtts", name: "邻家男孩 2.0", group: "General", gender: "Male" },
  { id: "zh_male_ruyaqingnian_uranus_bigtts", name: "儒雅青年 2.0", group: "General", gender: "Male" },
  { id: "zh_male_wennuanahu_uranus_bigtts", name: "温暖阿虎 2.0", group: "General", gender: "Male" },
  { id: "zh_female_gaolengyujie_uranus_bigtts", name: "高冷御姐 2.0", group: "General", gender: "Female" },
  { id: "zh_male_aojiaobazong_uranus_bigtts", name: "傲娇霸总 2.0", group: "General", gender: "Male" },
  { id: "zh_male_lanyinmianbao_uranus_bigtts", name: "懒音绵宝 2.0", group: "Roleplay", gender: "Male" },
  { id: "zh_male_fanjuanqingnian_uranus_bigtts", name: "反卷青年 2.0", group: "General", gender: "Male" },
  { id: "zh_female_wenroushunv_uranus_bigtts", name: "温柔淑女 2.0", group: "General", gender: "Female" },
  { id: "zh_female_gufengshaoyu_uranus_bigtts", name: "古风少御 2.0", group: "Roleplay", gender: "Female" },
  { id: "zh_male_huolixiaoge_uranus_bigtts", name: "活力小哥 2.0", group: "General", gender: "Male" },
  { id: "zh_male_xuanyijieshuo_uranus_bigtts", name: "悬疑解说 2.0", group: "Audiobook", gender: "Male" },
  { id: "zh_female_mengyatou_uranus_bigtts", name: "萌丫头 2.0", group: "General", gender: "Female" },
  { id: "zh_female_tiexinnvsheng_uranus_bigtts", name: "贴心女声 2.0", group: "General", gender: "Female" },
  { id: "zh_female_jitangmei_uranus_bigtts", name: "鸡汤妹妹 2.0", group: "General", gender: "Female" },
  { id: "zh_male_cixingjieshuonan_uranus_bigtts", name: "磁性解说男声 2.0", group: "General", gender: "Male" },
  { id: "zh_male_liangsangmengzai_uranus_bigtts", name: "亮嗓萌仔 2.0", group: "General", gender: "Male" },
  { id: "zh_female_kailangjiejie_uranus_bigtts", name: "开朗姐姐 2.0", group: "General", gender: "Female" },
  { id: "zh_male_gaolengchenwen_uranus_bigtts", name: "高冷沉稳 2.0", group: "General", gender: "Male" },
  { id: "zh_male_shenyeboke_uranus_bigtts", name: "深夜播客 2.0", group: "General", gender: "Male" },
  { id: "zh_female_qinqienv_uranus_bigtts", name: "亲切女声 2.0", group: "General", gender: "Female" },
  { id: "zh_male_kuailexiaodong_uranus_bigtts", name: "快乐小东 2.0", group: "General", gender: "Male" },
  { id: "zh_male_kailangxuezhang_uranus_bigtts", name: "开朗学长 2.0", group: "General", gender: "Male" },
  { id: "zh_male_youyoujunzi_uranus_bigtts", name: "悠悠君子 2.0", group: "General", gender: "Male" },
  { id: "zh_female_wenjingmaomao_uranus_bigtts", name: "文静毛毛 2.0", group: "General", gender: "Female" },
  { id: "zh_male_qingshuangnanda_uranus_bigtts", name: "清爽男大 2.0", group: "General", gender: "Male" },
  { id: "zh_male_yangguangqingnian_uranus_bigtts", name: "阳光青年 2.0", group: "General", gender: "Male" },
  { id: "zh_female_qingchezizi_uranus_bigtts", name: "清澈梓梓 2.0", group: "General", gender: "Female" },
  { id: "zh_female_tianmeiyueyue_uranus_bigtts", name: "甜美悦悦 2.0", group: "General", gender: "Female" },
  { id: "zh_male_wenrouxiaoge_uranus_bigtts", name: "温柔小哥 2.0", group: "General", gender: "Male" },
  { id: "zh_female_wenrouxiaoya_uranus_bigtts", name: "温柔小雅 2.0", group: "General", gender: "Female" },
  { id: "zh_male_tiancaitongsheng_uranus_bigtts", name: "天才童声 2.0", group: "General", gender: "Male" },
  { id: "zh_male_guanggaojieshuo_uranus_bigtts", name: "广告解说 2.0", group: "General", gender: "Male" },
  { id: "zh_female_shaoergushi_uranus_bigtts", name: "少儿故事 2.0", group: "Audiobook", gender: "Female" },
  { id: "ICL_uranus_en_female_charlie_tob", name: "Charlie 2.0", group: "Foreign language", gender: "Female" },
  { id: "ICL_uranus_en_male_ethan_tob", name: "Ethan 2.0", group: "Foreign language", gender: "Male" },
  { id: "ICL_uranus_en_male_noah_tob", name: "Noah 2.0", group: "Foreign language", gender: "Male" },
  { id: "ICL_uranus_zh_female_kefuwanjun_tob", name: "客服婉君 2.0", group: "Customer service", gender: "Female" },
  { id: "ICL_uranus_zh_female_yingxiaokefu_v2_tob", name: "营销小楠 2.0", group: "Customer service", gender: "Female" },
  { id: "ICL_uranus_zh_female_chengshuwenrou_tob", name: "成熟温柔 2.0", group: "Roleplay", gender: "Female" },
  { id: "ICL_uranus_zh_female_chunchenvsheng_tob", name: "纯澈女生 2.0", group: "General", gender: "Female" },
  { id: "ICL_uranus_zh_female_guaiqiaokeer_tob", name: "乖巧可儿 2.0", group: "Customer service", gender: "Female" },
  { id: "ICL_uranus_zh_female_kailangtingting_tob", name: "开朗婷婷 2.0", group: "Customer service", gender: "Female" },
  { id: "ICL_uranus_zh_female_lixingyuanzi_tob", name: "理性圆子 2.0", group: "Customer service", gender: "Female" },
  { id: "ICL_uranus_zh_female_nuanxinqianqian_tob", name: "暖心茜茜 2.0", group: "Customer service", gender: "Female" },
  { id: "ICL_uranus_zh_female_wenrounvshen_tob", name: "温柔女神 2.0", group: "General", gender: "Female" },
  { id: "ICL_uranus_zh_female_wenrouwenya_tob", name: "温柔文雅 2.0", group: "General", gender: "Female" },
  { id: "ICL_uranus_zh_female_zhixinjiejie_tob", name: "知心姐姐 2.0", group: "General", gender: "Female" },
  { id: "ICL_uranus_zh_female_yuanqitianmei_tob", name: "元气甜妹 2.0", group: "General", gender: "Female" },
  { id: "ICL_uranus_zh_female_zhixingwenwan_tob", name: "知性温婉 2.0", group: "General", gender: "Female" },
  { id: "ICL_uranus_zh_male_chenwenmingzai_tob", name: "沉稳明仔 2.0", group: "Customer service", gender: "Male" },
  { id: "ICL_uranus_zh_male_huoposhuanglang_tob", name: "活泼爽朗 2.0", group: "General", gender: "Male" },
  { id: "ICL_uranus_zh_male_kailangqingkuai_tob", name: "开朗轻快 2.0", group: "General", gender: "Male" },
  { id: "ICL_uranus_zh_male_nuanxintitie_tob", name: "暖心体贴 2.0", group: "General", gender: "Male" },
  { id: "ICL_uranus_zh_male_qingxinbobo_tob", name: "清新波波 2.0", group: "Customer service", gender: "Male" },
  { id: "ICL_uranus_zh_male_qinqiexiaozhuo_tob", name: "亲切小卓 2.0", group: "Customer service", gender: "Male" },
  { id: "ICL_uranus_zh_male_shuanglangxiaoyang_tob", name: "爽朗小阳 2.0", group: "Customer service", gender: "Male" },
  { id: "ICL_uranus_zh_male_wenrunxuezhe_tob", name: "温润学者 2.0", group: "Roleplay", gender: "Male" },
  { id: "ICL_uranus_zh_male_yangguangyangyang_tob", name: "阳光洋洋 2.0", group: "Customer service", gender: "Male" },
  { id: "ICL_uranus_zh_male_qingxinmumu_tob", name: "清新沐沐 2.0", group: "Customer service", gender: "Male" },
  { id: "ICL_uranus_zh_female_wenwanshanshan_tob", name: "温婉珊珊 2.0", group: "Customer service", gender: "Female" },
  { id: "ICL_uranus_zh_female_reqingaina_tob", name: "热情艾娜 2.0", group: "Customer service", gender: "Female" },
  { id: "ICL_uranus_zh_female_qingyingduoduo_tob", name: "轻盈朵朵 2.0", group: "Customer service", gender: "Female" },
];

const CHINESE_VOICE_NAMES: Readonly<Record<string, string>> = {
  Zephyr: "西风 · 女声 · 明亮",
  Puck: "帕克 · 男声 · 轻快",
  Charon: "卡戎 · 男声 · 清晰讲解",
  Kore: "科蕾 · 女声 · 坚定有力",
  Fenrir: "芬里尔 · 男声 · 热情激昂",
  Leda: "莱达 · 女声 · 青春洋溢",
  Orus: "奥鲁斯 · 男声 · 坚定沉稳",
  Aoede: "奥伊黛 · 女声 · 轻松洒脱",
  Callirrhoe: "卡莉罗 · 女声 · 随和自然",
  Autonoe: "奥托诺伊 · 女声 · 明快",
  Enceladus: "恩塞拉多斯 · 男声 · 轻柔气声",
  Iapetus: "伊阿佩托斯 · 男声 · 清澈",
  Umbriel: "安布里尔 · 男声 · 随和",
  Algieba: "阿尔吉巴 · 男声 · 流畅",
  Despina: "德斯皮娜 · 女声 · 柔顺",
  Erinome: "埃里诺梅 · 女声 · 清晰",
  Algenib: "阿尔吉尼布 · 男声 · 沙哑",
  Rasalgethi: "拉萨盖蒂 · 男声 · 清晰讲解",
  Laomedeia: "拉奥梅狄娅 · 女声 · 欢快",
  Achernar: "阿切纳 · 女声 · 轻柔",
  Alnilam: "阿尔尼拉姆 · 男声 · 坚定",
  Schedar: "舍达尔 · 男声 · 平稳",
  Gacrux: "加克鲁斯 · 女声 · 成熟",
  Pulcherrima: "普尔切里玛 · 女声 · 直率",
  Achird: "阿奇尔德 · 男声 · 亲切",
  Zubenelgenubi: "祖本内尔格努比 · 男声 · 随性",
  Vindemiatrix: "温德米亚特里克斯 · 女声 · 温柔",
  Sadachbia: "萨达克比亚 · 男声 · 活泼",
  Sadaltager: "萨达尔塔格 · 男声 · 博学",
  Sulafat: "苏拉法特 · 女声 · 温暖",

  "aura-2-thalia-en": "塔莉娅 · 女声 · 清晰有活力",
  "aura-2-andromeda-en": "安德洛梅达 · 女声 · 轻松自然",
  "aura-2-apollo-en": "阿波罗 · 男声 · 自信随和",
  "aura-2-arcas-en": "阿尔卡斯 · 男声 · 流畅自然",
  "aura-2-asteria-en": "阿斯特里娅 · 女声 · 清晰自信",
  "aura-2-athena-en": "雅典娜 · 女声 · 冷静专业",
  "aura-2-hera-en": "赫拉 · 女声 · 温暖沉稳",
  "aura-2-luna-en": "露娜 · 女声 · 亲切自然",
  "aura-2-orion-en": "奥里昂 · 男声 · 平和有礼",
  "aura-2-orpheus-en": "俄耳甫斯 · 男声 · 专业自信",
  "aura-2-perseus-en": "珀尔修斯 · 男声 · 专业清晰",
  "aura-2-zeus-en": "宙斯 · 男声 · 低沉稳重",

  zf_001: "中文女声 001",
  zf_002: "中文女声 002",
  zf_003: "中文女声 003",
  zf_004: "中文女声 004",
  zm_001: "中文男声 001",
  zm_002: "中文男声 002",
  zm_003: "中文男声 003",
  zm_004: "中文男声 004",
  af_maple: "枫叶 · 美式英语女声",
  af_sol: "索尔 · 美式英语女声",
  bf_vale: "薇尔 · 英式英语女声",
  af_heart: "心语 · 美式英语女声",
  af_bella: "贝拉 · 美式英语女声",
  am_adam: "亚当 · 美式英语男声",

  zh_female_vv_uranus_bigtts: "薇薇 2.0",
  zh_female_yingyujiaoxue_uranus_bigtts: "蒂娜老师 2.0",
  en_male_tim_uranus_bigtts: "蒂姆",
  en_female_dacey_uranus_bigtts: "黛西",
  en_female_stokie_uranus_bigtts: "斯托基",
  ICL_uranus_en_female_charlie_tob: "查莉 2.0",
  ICL_uranus_en_male_ethan_tob: "伊森 2.0",
  ICL_uranus_en_male_noah_tob: "诺亚 2.0",
};

type VoiceItem = { id: string; name: string };

export function voiceName(voice: VoiceItem, locale: Locale): string {
  return locale === "zh-CN" && Object.prototype.hasOwnProperty.call(CHINESE_VOICE_NAMES, voice.id)
    ? CHINESE_VOICE_NAMES[voice.id]!
    : voice.name;
}

export function voiceOptionLabel(
  voice: SimpleVoiceOption | VoiceLocalModelVoice,
  locale: Locale,
): string {
  if (locale === "zh-CN" || voice.name === voice.id) return voiceName(voice, locale);
  return `${voice.name} (${voice.id})`;
}

export function defaultVoiceLabel(
  label: string,
  voice: VoiceItem | undefined,
  locale: Locale,
): string {
  if (!voice) return label;
  const name = voiceName(voice, locale);
  return locale === "zh-CN" ? `${label}（${name}）` : `${label} (${name})`;
}

export function volcengineVoiceLabel(voice: VolcengineVoice, locale: Locale): string {
  const name = voiceName(voice, locale);
  if (!voice.gender) return name;
  const gender = locale === "zh-CN" ? (voice.gender === "Female" ? "女声" : "男声") : voice.gender;
  return `${name} · ${gender}`;
}

export interface BotVoicePickerState {
  hidden: boolean;
  ttsKind: VoiceRouteKind;
  defaultVoiceId: string;
}

const DEFAULT_VOICE_BY_TTS_KIND: Record<VoiceRouteKind, string> = {
  volcengine: "zh_female_vv_uranus_bigtts",
  deepgram: "aura-2-thalia-en",
  gemini: GEMINI_VOICE_DEFAULTS.voice,
  managed: "zf_001",
  compatible: "default",
};

export function resolveBotVoicePickerState(settings: VoiceSettingsFullView): BotVoicePickerState {
  if (settings.workspaceScope === "enterprise") {
    return {
      hidden: true,
      ttsKind: "volcengine",
      defaultVoiceId: "",
    };
  }
  const fallbackKind: VoiceRouteKind =
    settings.defaultProvider === "deepgram" ? "deepgram" : "volcengine";
  const ttsKind: VoiceRouteKind =
    settings.effectiveRoute?.tts.kind ?? settings.routing?.tts.kind ?? fallbackKind;
  const defaultVoiceId =
    settings.effectiveRoute?.tts.voice ||
    settings.routing?.tts.voice ||
    (ttsKind !== "gemini" ? settings.voice : "") ||
    DEFAULT_VOICE_BY_TTS_KIND[ttsKind];
  return {
    hidden: false,
    ttsKind,
    defaultVoiceId,
  };
}
