//! Each model's first preset is its default voice.

/// Provider ID, display name, and primary language tag.
pub(super) type Preset = (&'static str, &'static str, &'static str);

/// Qwen3-TTS. Voices are English given names; the dialect voices are the
/// reason to reach for this family over the other one.
pub(super) const QWEN3: [Preset; 12] = [
    ("Cherry", "芊悦", "zh-CN"),
    ("Serena", "苏瑶", "zh-CN"),
    ("Ethan", "晨煦", "zh-CN"),
    ("Chelsie", "千雪", "zh-CN"),
    ("Nofish", "不吃鱼", "zh-CN"),
    ("Dylan", "北京-晓东", "zh-CN"),
    ("Jada", "上海-阿珍", "zh-CN"),
    ("Sunny", "四川-晴儿", "zh-CN"),
    ("Rocky", "粤语-阿强", "zh-CN"),
    ("Kiki", "粤语-阿清", "zh-CN"),
    ("Jennifer", "詹妮弗", "en-US"),
    ("Ryan", "甜茶", "en-US"),
];

/// Qwen-Audio-3.0-TTS, which shares its engine with CosyVoice — the error
/// messages say `[cosyvoice:]` outright. Voice ids still do not carry across:
/// `longanhuan_v3.6` here is not `longanhuan` / `longanhuan_v3` on CosyVoice.
///
/// The first twelve are the flash model's complete system-voice list. Below
/// them is a reading-shaped pick from the ~600 "basic" voices the same model
/// serves under `qwen-audio-3.0-tts-flash-<suffix>` ids (the 有声阅读/知识分享
/// rows of the published Excel); the picker's typed-id path reaches the rest.
/// Every entry here returned audio from the live account on 2026-08-30.
pub(super) const QWEN_AUDIO: [Preset; 19] = [
    ("longanfengyue", "龙安风悦", "zh-CN"),
    ("longanyuanfei", "龙安元妃", "zh-CN"),
    ("longanlingxi", "龙安灵希", "zh-CN"),
    ("longanxiaoxin", "龙安小昕", "zh-CN"),
    ("longanhuan_v3.6", "龙安欢", "zh-CN"),
    ("longjielidou_v3.6", "龙杰力豆", "zh-CN"),
    ("longpaopao_v3.6", "龙泡泡", "zh-CN"),
    ("longhuohuo_v3.6", "龙火火", "zh-CN"),
    ("longchuanshu_v3.6", "龙川叔", "zh-CN"),
    ("loongmary", "loongmary", "en-GB"),
    ("loongeva_v3.6", "loongeva", "en-US"),
    ("loongjohn", "loongJohn", "en-US"),
    (
        "qwen-audio-3.0-tts-flash-longrongtaolian",
        "龙蓉桃涟（有声阅读）",
        "zh-CN",
    ),
    (
        "qwen-audio-3.0-tts-flash-longyimuling",
        "龙翼暮凌（有声阅读）",
        "zh-CN",
    ),
    (
        "qwen-audio-3.0-tts-flash-longyuyaoluan",
        "龙羽瑶鸾（有声阅读）",
        "zh-CN",
    ),
    (
        "qwen-audio-3.0-tts-flash-longnilanfeng",
        "龙霓岚凤（有声阅读）",
        "zh-CN",
    ),
    (
        "qwen-audio-3.0-tts-flash-longjinlianxiao",
        "龙瑾涟晓（有声阅读）",
        "zh-CN",
    ),
    (
        "qwen-audio-3.0-tts-flash-loongadriangao",
        "Adrian Gao（阅读）",
        "en-US",
    ),
    (
        "qwen-audio-3.0-tts-flash-loongivyhu",
        "Ivy Hu（朗诵）",
        "en-US",
    ),
];

/// Qwen-Audio 4. Locale denotes the voice's primary style, not a language restriction.
/// https://help.aliyun.com/zh/model-studio/qwen-audio-tts-voice-list
pub(super) const QWEN_AUDIO_4: [Preset; 33] = [
    (
        voicex_core::settings::QWEN_AUDIO_4_DEFAULT_VOICE,
        "苏怀宁（有声书）",
        "zh-CN",
    ),
    ("chengshuyan_v4", "程书晏（有声书）", "zh-CN"),
    ("xuyanchu_v4", "许言初（新闻）", "zh-CN"),
    ("wenhuaizhi_v4", "闻怀之（旁白）", "zh-CN"),
    ("longxiu_v4", "龙修（有声书）", "zh-CN"),
    ("huozhuoshi_v4", "霍拙石（旁白）", "zh-CN"),
    ("anmingyuan_v4", "安明远（有声书）", "zh-CN"),
    ("liangmoheng_v4", "梁墨衡（说书人）", "zh-CN"),
    ("Claire_v4", "Claire（英文女声）", "en-US"),
    ("Ethan_v4", "Ethan（英文男声）", "en-US"),
    ("Abby_v4", "Abby（美式女声）", "en-US"),
    ("Beth_v4", "Beth（美式女声）", "en-US"),
    ("Cally_v4", "Cally（美式女声）", "en-US"),
    ("longanlingxin_v4", "龙安灵心（社交陪伴）", "zh-CN"),
    ("longanlingxi_v4", "龙安灵希（社交陪伴）", "zh-CN"),
    ("longanfengyue_v4", "龙安风悦（社交陪伴）", "zh-CN"),
    ("tangxiaoning_v4", "唐小柠（小女孩）", "zh-CN"),
    ("longanhuan_v4", "龙安欢（社交陪伴）", "zh-CN"),
    ("xunanchuan_v4", "许南川（社交陪伴）", "zh-CN"),
    ("fangqingyue_v4", "方清越（体育解说）", "zh-CN"),
    ("hanjinzhou_v4", "韩劲舟（体育解说）", "zh-CN"),
    ("heyaochen_v4", "贺曜辰（体育解说）", "zh-CN"),
    ("zhouzhiheng_v4", "周知衡（体育解说）", "zh-CN"),
    ("chenganhe_v4", "程安和（客服）", "zh-CN"),
    ("linyujia_v4", "林语嘉（客服）", "zh-CN"),
    ("qiaoqingyou_v4", "乔晴悠（客服）", "zh-CN"),
    ("suyuan_v4", "苏予安（客服）", "zh-CN"),
    ("fangtinglan_v4", "方庭岚（客服）", "zh-CN"),
    ("chenzhaoyang_v4", "陈昭阳（客服）", "zh-CN"),
    ("longxiaoxia_v4", "龙小夏（语音助手）", "zh-CN"),
    ("yuxiaoyun_v4", "于小云（广播）", "zh-CN"),
    ("longling_v4", "龙铃（童声）", "zh-CN"),
    ("longniuniu_v4", "龙牛牛（儿童有声书）", "zh-CN"),
];

/// Qwen-Audio-3.1-TTS system voices: every non-character voice on the published
/// list (the 15 role-play voices are reachable through the picker's typed-id
/// path). All carry a `_v3.1` suffix, and 3.0's ids — basic voices included —
/// come back as `Engine error [411]`, so 3.1 needs its own voice setting.
/// There is no 3.1 equivalent of 3.0's ~600 basic voices.
///
/// The default leads: its listed uses are 有声书、旁白、新闻播报, i.e. reading.
/// `longanfengyue_v3.1` is *not* 3.0's default voice with a suffix — on 3.1 it
/// is a 东北话 voice. Every entry here returned audio on 2026-09-23.
pub(super) const QWEN_AUDIO_31: [Preset; 41] = [
    ("anxiaolan_v3.1", "安小岚", "zh-CN"),
    ("xieshurou_v3.1", "谢舒柔", "zh-CN"),
    ("wenhuaizhi_v3.1", "闻怀之", "zh-CN"),
    ("xuyanchu_v3.1", "许言初", "zh-CN"),
    ("xuyuyuan_v3.1", "许玉远", "zh-CN"),
    ("xiaoxingzhi_v3.1", "萧行之", "zh-CN"),
    ("guyunshu_v3.1", "顾云舒", "zh-CN"),
    ("yeqinghe_v3.1", "叶清禾", "zh-CN"),
    ("wenhuaiqing_v3.1", "温怀清", "zh-CN"),
    ("yuxiaoyun_v3.1", "于小云", "zh-CN"),
    ("qiaoxiaojiao_v3.1", "乔小娇", "zh-CN"),
    ("xiaxiaochen_v3.1", "夏小晨", "zh-CN"),
    ("baiqinglan_v3.1", "白清岚", "zh-CN"),
    ("anruorou_v3.1", "安若柔", "zh-CN"),
    ("yunhuanhuan_v3.1", "云欢欢", "zh-CN"),
    ("xuxiaoqiao_v3.1", "徐小俏", "zh-CN"),
    ("baianran_v3.1", "白安然", "zh-CN"),
    ("yezhiqing_v3.1", "叶知晴", "zh-CN"),
    ("anyuqing_v3.1", "安语晴", "zh-CN"),
    ("anmingyuan_v3.1", "安明远", "zh-CN"),
    ("huozhuoshi_v3.1", "霍拙石", "zh-CN"),
    ("andi_v3.1", "安迪（ABC 口音）", "zh-CN"),
    ("longanhuan_v3.1", "龙安欢（重庆话）", "zh-CN"),
    ("longanlingxin_v3.1", "龙安灵心（云南话）", "zh-CN"),
    ("longanfengyue_v3.1", "龙安风悦（东北话）", "zh-CN"),
    ("xunanchuan_v3.1", "许南川（甘肃话）", "zh-CN"),
    ("Emily_v3.1", "Emily", "en-GB"),
    ("Luna_v3.1", "Luna", "en-GB"),
    ("Eric_v3.1", "Eric", "en-GB"),
    ("Luca_v3.1", "Luca", "en-GB"),
    ("Abby_v3.1", "Abby", "en-US"),
    ("Annie_v3.1", "Annie", "en-US"),
    ("Ava_v3.1", "Ava", "en-US"),
    ("Beth_v3.1", "Beth", "en-US"),
    ("Betty_v3.1", "Betty", "en-US"),
    ("Cally_v3.1", "Cally", "en-US"),
    ("Cindy_v3.1", "Cindy", "en-US"),
    ("Donna_v3.1", "Donna", "en-US"),
    ("Andy_v3.1", "Andy", "en-US"),
    ("Brian_v3.1", "Brian", "en-US"),
    ("David_v3.1", "David", "en-US"),
];

/// CosyVoice-v3-flash system voices. The service has eighty-plus; this is the
/// reading-shaped subset that the live account accepted. The picker still
/// accepts a typed id, so the rest stay reachable.
///
/// Language tags follow the voice list's primary language and the convention
/// the Qwen3 table set: dialect voices (Cantonese included) are `zh-CN`, so
/// filtering the picker by language behaves the same under every model. Per
/// the published list, `loongbella_v3` is a Mandarin+English voice despite the
/// `loong` prefix that marks the English-only ones.
pub(super) const COSYVOICE: [Preset; 10] = [
    ("longanyang", "龙安洋", "zh-CN"),
    ("longanhuan", "龙安欢", "zh-CN"),
    ("longanhuan_v3", "龙安欢（方言）", "zh-CN"),
    ("longhuhu_v3", "龙呼呼", "zh-CN"),
    ("longjiaxin_v3", "龙嘉欣（粤语）", "zh-CN"),
    ("longlaotie_v3", "龙老铁", "zh-CN"),
    ("longsanshu_v3", "龙三叔", "zh-CN"),
    ("longshuo_v3", "龙硕", "zh-CN"),
    ("loongabby_v3", "loongabby", "en-US"),
    ("loongbella_v3", "Bella3.0", "zh-CN"),
];
