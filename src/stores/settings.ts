import { SEED_TTS_2, SEED_TTS_3, defaultSeedVoice, type AliyunModel, type SeedTtsModel, type TtsProviderValue } from '../utils/ttsOptions'
import { ASR_MODEL_DEFAULTS } from '../utils/asrModels'
import llmModels from '../shared/llmModels.json'
import localAsrModels from '../shared/localAsrModels.json'
import transcribeAsrModels from '../shared/transcribeAsrModels.json'
import readingLimits from '../shared/readingLimits.json'
import type { SummaryDetail } from '../utils/summaryReading'
import { defineStore, acceptHMRUpdate } from 'pinia'
import { computed, ref, watch } from 'vue'
import { invoke } from '@tauri-apps/api/core'
import type { UiLanguage } from '../i18n'
import type { UiTheme } from '../theme'
import { getDefaultPrompt } from '../utils/llmPrompts'
import { isMacOS } from '../utils/platform'
import type { LlmApiModeValue, LlmProviderValue, OpenAiServiceTier } from '../utils/llmOptions'

export interface CustomLlmEndpoint {
    id: string
    name: string
    baseUrl: string
    apiKey: string
    model: string
    apiMode: LlmApiModeValue
    // '' asks for the lowest reasoning the endpoint has, spelled per vendor by
    // the backend; 'server_default' sends nothing; anything else is sent as
    // `reasoning_effort`.
    reasoningEffort: string
    // JSON object merged into every request body, for knobs with no standard
    // spelling: `{"enable_thinking": false}`, `{"thinking": {"type": "disabled"}}`.
    extraBody: string
}

export interface AppSettings {
    uiLanguage: UiLanguage
    uiTheme: UiTheme
    modelDefaultsVersion: number
    hotkeyDefaultsVersion: number

    // ASR
    asrProviderType: 'volcengine' | 'google' | 'funasr' | 'qwen' | 'gemini' | 'cohere' | 'openai' | 'elevenlabs' | 'soniox' | 'stepaudio' | 'mimo' | 'deepseek' | 'baidu' | 'tencent' | 'coli' | 'qwen-local' | 'transcribe-local'
    asrAppKey: string
    asrAccessKey: string
    asrResourceId: string
    asrWsUrl: string
    enableNonstream: boolean
    endWindowSize: number | null
    forceToSpeechTime: number | null
    enableDdc: boolean
    enableAsrContext: boolean
    asrDictionaryEnabled: Partial<Record<AppSettings['asrProviderType'], boolean>>
    qwenLocalModel: string
    qwenLocalLanguage: string
    qwenLocalUseDictionary: boolean // Legacy preference, used when no per-provider override exists.
    transcribeLocalModel: string
    transcribeLocalLanguage: string
    coliCommandPath: string
    coliSensevoiceModelPath: string
    coliLanguage: 'auto' | 'zh' | 'en' | 'ja' | 'ko' | 'yue'
    coliUseVad: boolean
    coliAsrIntervalMs: number
    coliFinalRefinementMode: 'off' | 'sensevoice' | 'whisper'
    coliRealtime: boolean

    // ASR Provider: Google Cloud Speech-to-Text V2
    googleSttApiKey: string
    googleSttProjectId: string
    googleSttLanguageCode: string
    googleSttLocation: string
    googleSttEndpointing: 'supershort' | 'short' | 'standard'
    googleSttPhraseBoost: number

    // ASR Provider: DashScope Fun-ASR realtime
    funasrApiKey: string
    funasrModel: string
    funasrWsUrl: string
    funasrLanguage: string

    // ASR Provider: Qwen Realtime ASR
    qwenAsrApiKey: string
    qwenAsrRecognitionMode: 'realtime' | 'batch'
    qwenAsrModel: string
    qwenAsrBatchModel: string
    qwenAsrWsUrl: string
    qwenAsrWorkspaceId: string
    qwenAsrLanguage: string
    qwenAsrPostRecordingRefine: boolean
    qwenAsrVocabularyId: string
    qwenAsrHotwordWeight: number
    qwenAsrSemanticPunctuationEnabled: boolean
    qwenAsrNativePolish: boolean
    qwenAsrMaxSentenceSilenceMs: number
    qwenAsrHeartbeat: boolean
    geminiApiKey: string
    geminiModel: string
    geminiLiveModel: string
    geminiLanguage: 'auto' | 'zh' | 'en' | 'zh-en'
    geminiRecognitionMode: 'batch' | 'realtime'
    geminiPostRecordingRefine: 'off' | 'batch_refine'
    cohereApiKey: string
    cohereModel: string
    cohereLanguage: string

    openaiAsrApiKey: string
    openaiAsrRefineModel: string
    openaiAsrModel: string
    openaiAsrBaseUrl: string
    openaiAsrLanguage: string
    openaiAsrPrompt: string
    openaiAsrMode: 'batch' | 'realtime'
    openaiAsrDelay: '' | 'minimal' | 'low' | 'medium' | 'high' | 'xhigh'
    openaiAsrPostRecordingRefine: 'off' | 'batch_refine'

    // ASR Provider: ElevenLabs
    elevenlabsApiKey: string
    elevenlabsRecognitionMode: 'realtime' | 'batch'
    elevenlabsPostRecordingRefine: 'off' | 'batch_refine'
    elevenlabsRealtimeModel: string
    elevenlabsBatchModel: string
    elevenlabsLanguage: string
    elevenlabsEnableKeyterms: boolean // Legacy preference, used when no per-provider override exists.

    // ASR Provider: Soniox
    sonioxApiKey: string
    sonioxModel: string
    sonioxLanguage: string
    sonioxMaxEndpointDelayMs: number | null

    // ASR Provider: StepAudio
    stepaudioApiKey: string
    stepaudioModel: string
    stepaudioBaseUrl: string
    stepaudioLanguage: 'auto' | 'zh' | 'en' | ''

    baiduApiKey: string

    tencentAsrAppId: string
    tencentAsrSecretId: string
    tencentAsrSecretKey: string
    tencentAsrModel: string

    // ASR Provider: Xiaomi MiMo
    mimoApiKey: string
    mimoModel: string
    mimoBaseUrl: string
    mimoLanguage: 'auto' | 'zh' | 'en' | ''

    // LLM
    enableLlmCorrection: boolean
    llmProviderType: LlmProviderValue
    llmPromptTemplate: string
    translationPromptTemplate: string
    enableLlmHistoryContext: boolean
    translationEnabled: boolean
    translationTriggerMode: 'double_tap' | 'off'
    translationTargetLanguage: string
    doubleTapWindowMs: number

    // LLM Provider: Volcengine
    llmVolcengineBaseUrl: string
    llmVolcengineApiKey: string
    llmVolcengineModel: string
    llmVolcengineReasoningEffort: string | null

    // LLM Provider: OpenAI
    llmOpenaiBaseUrl: string
    llmOpenaiApiKey: string
    llmOpenaiModel: string
    llmOpenaiServiceTier: OpenAiServiceTier
    llmOpenaiReasoningEffort: string | null

    // LLM Provider: Qwen (DashScope)
    llmQwenBaseUrl: string
    llmQwenApiKey: string
    llmQwenModel: string
    llmQwenReasoningEffort: string | null

    // LLM Provider: DeepSeek (official OpenAI-compatible API)
    llmDeepseekBaseUrl: string
    llmDeepseekApiKey: string
    llmDeepseekModel: string
    llmDeepseekReasoningEffort: string | null

    // LLM Provider: Gemini (Google Generative AI)
    llmGeminiBaseUrl: string
    llmGeminiApiKey: string
    llmGeminiModel: string
    llmGeminiReasoningEffort: string | null

    // LLM Provider: Anthropic (native Messages API)
    llmAnthropicBaseUrl: string
    llmAnthropicApiKey: string
    llmAnthropicModel: string
    llmAnthropicReasoningEffort: string | null

    // LLM Provider: Custom (multiple named OpenAI-compatible endpoints)
    llmCustomEndpoints: CustomLlmEndpoint[]
    llmActiveCustomEndpointId: string

    // Hotkey
    hotkeyConfig: string | null
    holdThresholdMs: number
    maxRecordingMinutes: number

    // Selected-text reading (TTS) — feature-level settings only. Every
    // synthesis parameter belongs to a provider block below, rate and volume
    // included: engines differ in baseline speed and loudness.
    ttsEnabled: boolean
    ttsProviderType: TtsProviderValue
    ttsHotkeyConfig: string | null
    ttsClipboardFallback: boolean
    // Both reading keys read the clipboard when no selection can be read.
    // Not `ttsClipboardFallback`, which reads the *selection* via a copy.
    ttsClipboardWhenNoSelection: boolean
    /** Maximum input characters for plain reading; zero means unlimited. */
    ttsReadMaxChars: number
    ttsSummaryEnabled: boolean
    ttsSummaryHotkeyConfig: string | null
    ttsSummaryMaxChars: number
    ttsSummaryDetail: SummaryDetail
    ttsSummaryPromptTemplate: string | null

    // Translate-and-read: one LLM call between the selection and the engine.
    // `ttsTranslate*` is deliberately not `translation*` — that prefix belongs
    // to dictation's translate mode, a different feature.
    ttsTranslateEnabled: boolean
    ttsTranslateHotkeyConfig: string | null
    /** 'auto' or a code from TTS_LANGUAGES */
    ttsTranslateSourceLanguage: string
    ttsTranslateTargetLanguage: string
    ttsTranslateMaxChars: number
    ttsTranslatePromptTemplate: string
    /** provider or `aliyun:<model>` → voice id; missing entry reuses the reading voice */
    ttsTranslateVoiceOverrides: Record<string, string>
    ttsTranslateCopyToClipboard: boolean
    ttsTranslateSaveHistory: boolean
    /** 'follow' (the LLM page's active provider), a provider key, or `custom:<id>` */
    ttsLlmProviderKey: string
    ttsPreprocessEnabled: boolean
    ttsPreprocessPromptTemplate: string
    ttsCaptionsEnabled: boolean

    // TTS Provider: macOS system voice
    systemTtsVoiceId: string
    /** Normalized 0..1. The UI shows it as a 0.5x–2x multiplier of 0.5. */
    systemTtsRate: number
    systemTtsVolume: number
    /** System engine scale 0.5..2.0, where 1.0 is neutral. */
    systemTtsPitch: number

    // TTS Provider: Volcengine (Doubao Seed-TTS)
    volcTtsModel: SeedTtsModel
    volcTtsApiKey: string
    /** The model string, not the console's instance id. */
    volcTtsResourceId: string
    volcTtsSpeakerV3: string
    volcTtsPitchV3: number
    volcTtsInstructionV3: string
    volcTtsSpeaker: string
    volcTtsRate: number
    volcTtsVolume: number

    // TTS Provider: Alibaba Cloud Model Studio (百炼)
    aliyunTtsApiKey: string
    /** The models are separate services; the backend maps between them. */
    aliyunTtsModel: AliyunModel
    /** One voice per model family — each rejects the others' ids outright. */
    aliyunTtsVoiceQwen3: string
    aliyunTtsVoiceQwenAudio: string
    aliyunTtsVoiceQwenAudio31: string
    aliyunTtsVoiceCosyVoice: string
    aliyunTtsVoiceCosyVoiceV35: string
    aliyunTtsInstruction: string
    aliyunTtsRate: number
    aliyunTtsVolume: number

    // TTS Provider: DeepSeek
    deepseekTtsVoice: string
    deepseekTtsVolume: number

    // TTS Provider: Xiaomi MiMo
    mimoTtsApiKey: string
    mimoTtsVoice: string
    /** Natural-language style instruction — MiMo's only delivery control;
     * the API has no speed or pitch parameter. Empty means none. */
    mimoTtsInstruction: string
    /** Local playback gain; the API has no volume parameter either. */
    mimoTtsVolume: number

    // TTS Provider: Azure Speech (Microsoft Cognitive Services)
    azureTtsApiKey: string
    /** Azure region short name (eastus, eastasia, …) — keys are per region. */
    azureTtsRegion: string
    azureTtsVoice: string
    azureTtsRate: number
    /** Local playback gain, like the other cloud providers. */
    azureTtsVolume: number

    // Microsoft Edge online Read Aloud (no credentials).
    edgeTtsVoice: string
    edgeTtsRate: number
    edgeTtsPitchHz: number
    edgeTtsVolume: number

    // Input
    inputDeviceUid: string | null
    playRecordingReadySound: boolean
    muteOutputWhileRecording: boolean
    textInjectionMode: 'pasteboard' | 'typing'
    textInjectionOverrides: Array<{
        platform: string
        appName: string
        matchKind: string
        matchValue: string
        mode: 'pasteboard' | 'typing'
        skipClipboardRestore?: boolean
    }>
    hudTransparent: boolean

    // Sync
    syncEnabled: boolean
    syncServerUrl: string
    syncToken: string
    syncSharedSecret: string
    syncDeviceName: string

    // Retention
    audioRetentionDays: number
    textRetentionDays: number

    // Dictionary
    dictionaryText: string

    // Post-Processing
    removeTrailingPunctuation: boolean
    shortSentenceThreshold: number
    removeBlankLines: boolean
    replacementRules: Array<{
        id: string
        keyword: string
        replacement: string
        matchMode: 'exact' | 'contains' | 'regex'
        enabled: boolean
    }>

    // Online Hotwords
    volcAccessKey: string
    volcSecretKey: string
    volcAppId: string
    onlineHotwordId: string
    remoteHotwordUpdatedAt: string
    localHotwordUpdatedAt: string

    // Diagnostics
    enableDiagnostics: boolean

    // Daily update check (official release builds only)
    autoCheckUpdates: boolean
}

export interface HotwordSyncResult {
    status: string
    message: string
    remote_updated_at: string
    local_updated_at: string
    diagnostics?: HotwordSyncDiagnostics
}

export interface HotwordSyncDiagnostics {
    server_updated_at: string
    remote_synced_at: string
    local_updated_at: string
    local_word_count: number
    remote_word_count: number
    server_newer: boolean
    local_newer: boolean
    count_mismatch: boolean
    has_file_content: boolean
    file_size: number
    linked_table_id: string
    table_name: string
}

const defaultSettings: AppSettings = {
    uiLanguage: 'system',
    uiTheme: 'system',
    modelDefaultsVersion: 1,
    hotkeyDefaultsVersion: 1,
    asrProviderType: 'volcengine',
    asrAppKey: '',
    asrAccessKey: '',
    asrResourceId: 'volc.seedasr.sauc.duration',
    asrWsUrl: 'wss://openspeech.bytedance.com/api/v3/sauc/bigmodel_async',
    enableNonstream: false,
    endWindowSize: 1400,
    forceToSpeechTime: 3500,
    enableDdc: true,
    enableAsrContext: false,
    asrDictionaryEnabled: {},
    qwenLocalModel: localAsrModels.models[0].id,
    qwenLocalLanguage: 'Chinese',
    qwenLocalUseDictionary: true,
    transcribeLocalModel: transcribeAsrModels.models[0].id,
    transcribeLocalLanguage: 'Chinese',
    coliCommandPath: '',
    coliSensevoiceModelPath: '',
    coliLanguage: 'auto',
    coliUseVad: true,
    coliAsrIntervalMs: 1000,
    coliFinalRefinementMode: 'off',
    coliRealtime: true,

    googleSttApiKey: '',
    googleSttProjectId: '',
    googleSttLanguageCode: 'cmn-Hans-CN, en-US',
    googleSttLocation: 'us',
    googleSttEndpointing: 'supershort',
    googleSttPhraseBoost: 8,

    funasrApiKey: '',
    funasrModel: ASR_MODEL_DEFAULTS.funasr,
    funasrWsUrl: 'wss://dashscope.aliyuncs.com/api-ws/v1/inference',
    funasrLanguage: '',

    qwenAsrApiKey: '',
    qwenAsrRecognitionMode: 'realtime',
    qwenAsrModel: ASR_MODEL_DEFAULTS.qwen,
    qwenAsrBatchModel: ASR_MODEL_DEFAULTS.qwenBatch,
    qwenAsrWsUrl: 'wss://dashscope.aliyuncs.com/api-ws/v1/realtime',
    qwenAsrWorkspaceId: '',
    qwenAsrLanguage: '',
    qwenAsrPostRecordingRefine: false,
    qwenAsrVocabularyId: '',
    qwenAsrHotwordWeight: 4,
    qwenAsrSemanticPunctuationEnabled: false,
    qwenAsrNativePolish: false,
    qwenAsrMaxSentenceSilenceMs: 1300,
    qwenAsrHeartbeat: false,
    geminiApiKey: '',
    geminiModel: ASR_MODEL_DEFAULTS.gemini,
    geminiLiveModel: ASR_MODEL_DEFAULTS.geminiLive,
    geminiLanguage: 'auto',
    geminiRecognitionMode: 'batch',
    geminiPostRecordingRefine: 'off',
    cohereApiKey: '',
    cohereModel: ASR_MODEL_DEFAULTS.cohere,
    cohereLanguage: 'zh',
    openaiAsrApiKey: '',
    openaiAsrModel: ASR_MODEL_DEFAULTS.openai,
    openaiAsrRefineModel: ASR_MODEL_DEFAULTS.openaiRefine,
    openaiAsrBaseUrl: 'https://api.openai.com/v1',
    openaiAsrLanguage: '',
    openaiAsrPrompt: '',
    openaiAsrMode: 'batch',
    openaiAsrDelay: '',
    openaiAsrPostRecordingRefine: 'off',
    elevenlabsApiKey: '',
    elevenlabsRecognitionMode: 'realtime',
    elevenlabsPostRecordingRefine: 'off',
    elevenlabsRealtimeModel: ASR_MODEL_DEFAULTS.elevenlabsRealtime,
    elevenlabsBatchModel: ASR_MODEL_DEFAULTS.elevenlabsBatch,
    elevenlabsLanguage: '',
    elevenlabsEnableKeyterms: true,
    sonioxApiKey: '',
    sonioxModel: ASR_MODEL_DEFAULTS.soniox,
    sonioxLanguage: '',
    sonioxMaxEndpointDelayMs: null,
    stepaudioApiKey: '',
    stepaudioModel: ASR_MODEL_DEFAULTS.stepaudio,
    stepaudioBaseUrl: 'https://api.stepfun.com/v1',
    stepaudioLanguage: 'auto',
    baiduApiKey: '',
    tencentAsrAppId: '',
    tencentAsrSecretId: '',
    tencentAsrSecretKey: '',
    tencentAsrModel: ASR_MODEL_DEFAULTS.tencent,
    mimoApiKey: '',
    mimoModel: ASR_MODEL_DEFAULTS.mimo,
    mimoBaseUrl: 'https://api.xiaomimimo.com/v1',
    mimoLanguage: 'auto',

    enableLlmCorrection: false,
    llmProviderType: 'volcengine',
    llmPromptTemplate: getDefaultPrompt('assistant', 'zh-CN'),
    enableLlmHistoryContext: false,
    translationPromptTemplate: getDefaultPrompt('translation', 'zh-CN'),
    translationEnabled: true,
    translationTriggerMode: 'double_tap',
    translationTargetLanguage: 'en',
    doubleTapWindowMs: 400,

    llmVolcengineBaseUrl: 'https://ark.cn-beijing.volces.com/api/v3',
    llmVolcengineApiKey: '',
    llmVolcengineModel: llmModels.volcengineDefaultModel,
    llmVolcengineReasoningEffort: null,

    llmOpenaiBaseUrl: llmModels.openaiBaseUrl,
    llmOpenaiApiKey: '',
    llmOpenaiModel: llmModels.openaiDefaultModel,
    llmOpenaiServiceTier: 'default',
    llmOpenaiReasoningEffort: null,

    llmQwenBaseUrl: 'https://dashscope.aliyuncs.com/compatible-mode/v1',
    llmQwenApiKey: '',
    llmQwenModel: llmModels.qwenDefaultModel,
    llmQwenReasoningEffort: null,

    llmDeepseekBaseUrl: llmModels.deepseekBaseUrl,
    llmDeepseekApiKey: '',
    llmDeepseekModel: llmModels.deepseekDefaultModel,
    llmDeepseekReasoningEffort: null,

    llmGeminiBaseUrl: llmModels.geminiBaseUrl,
    llmGeminiApiKey: '',
    llmGeminiModel: llmModels.geminiDefaultModel,
    llmGeminiReasoningEffort: null,

    llmAnthropicBaseUrl: 'https://api.anthropic.com',
    llmAnthropicApiKey: '',
    llmAnthropicModel: 'claude-haiku-5-5',
    llmAnthropicReasoningEffort: null,

    llmCustomEndpoints: [],
    llmActiveCustomEndpointId: '',

    hotkeyConfig: null,
    holdThresholdMs: 1000,
    maxRecordingMinutes: 5,

    ttsEnabled: true,
    // Mirrors `default_tts_provider_type` in src-tauri/src/commands/settings.rs:
    // the system voice only exists on macOS; elsewhere Edge needs no key.
    ttsProviderType: isMacOS ? 'system' : 'edge',
    ttsHotkeyConfig: null,
    ttsClipboardFallback: true,
    ttsClipboardWhenNoSelection: true,
    ttsReadMaxChars: readingLimits.defaultReadMaxChars,
    ttsSummaryEnabled: false,
    ttsSummaryHotkeyConfig: null,
    ttsSummaryMaxChars: readingLimits.defaultSummaryMaxChars,
    ttsSummaryDetail: 'standard',
    ttsSummaryPromptTemplate: null,

    ttsTranslateEnabled: true,
    ttsTranslateHotkeyConfig: null,
    ttsTranslateSourceLanguage: 'auto',
    ttsTranslateTargetLanguage: 'en',
    ttsTranslateMaxChars: readingLimits.defaultTranslateMaxChars,
    ttsTranslatePromptTemplate: getDefaultPrompt('ttsTranslate', 'zh-CN'),
    ttsTranslateVoiceOverrides: {},
    ttsTranslateCopyToClipboard: false,
    ttsTranslateSaveHistory: true,
    ttsLlmProviderKey: 'follow',
    ttsPreprocessEnabled: false,
    ttsPreprocessPromptTemplate: getDefaultPrompt('ttsPreprocess', 'zh-CN'),
    ttsCaptionsEnabled: true,

    systemTtsVoiceId: '',
    systemTtsRate: 0.5,
    systemTtsVolume: 1,
    systemTtsPitch: 1,

    volcTtsModel: SEED_TTS_3,
    volcTtsApiKey: '',
    volcTtsResourceId: SEED_TTS_2,
    volcTtsSpeaker: defaultSeedVoice(SEED_TTS_2),
    volcTtsSpeakerV3: defaultSeedVoice(SEED_TTS_3),
    volcTtsPitchV3: 0,
    volcTtsInstructionV3: '',
    volcTtsRate: 0.5,
    volcTtsVolume: 1,

    aliyunTtsApiKey: '',
    aliyunTtsModel: 'qwen-audio-3.1-tts-flash',
    aliyunTtsVoiceQwen3: 'Cherry',
    aliyunTtsVoiceQwenAudio: 'longanfengyue',
    aliyunTtsVoiceQwenAudio31: 'anxiaolan_v3.1',
    aliyunTtsVoiceCosyVoice: 'longanyang',
    aliyunTtsVoiceCosyVoiceV35: '',
    // Keep in step with DEFAULT_INSTRUCTION in src-tauri/src/tts/aliyun.rs.
    aliyunTtsInstruction: '语调平和，语速均匀，音量稳定，客观陈述，不夸张不起伏',
    aliyunTtsRate: 0.5,
    aliyunTtsVolume: 1,

    deepseekTtsVoice: 'stella',
    deepseekTtsVolume: 1,
    mimoTtsApiKey: '',
    mimoTtsVoice: 'mimo_default',
    mimoTtsInstruction: '',
    mimoTtsVolume: 1,

    azureTtsApiKey: '',
    azureTtsRegion: 'eastus',
    azureTtsVoice: 'zh-CN-XiaoyuMultilingualNeural',
    azureTtsRate: 0.5,
    azureTtsVolume: 1,

    edgeTtsVoice: 'zh-CN-XiaoxiaoNeural',
    edgeTtsRate: 0.5,
    edgeTtsPitchHz: 0,
    edgeTtsVolume: 1,

    inputDeviceUid: null,
    playRecordingReadySound: true,
    muteOutputWhileRecording: false,
    textInjectionMode: 'pasteboard',
    textInjectionOverrides: [],
    hudTransparent: false,

    syncEnabled: false,
    syncServerUrl: '',
    syncToken: '',
    syncSharedSecret: '',
    syncDeviceName: '',

    audioRetentionDays: 7,
    textRetentionDays: 30,

    dictionaryText: '',

    removeTrailingPunctuation: true,
    shortSentenceThreshold: 5,
    removeBlankLines: false,
    replacementRules: [],

    volcAccessKey: '',
    volcSecretKey: '',
    volcAppId: '',
    onlineHotwordId: '',
    remoteHotwordUpdatedAt: '',
    localHotwordUpdatedAt: '',

    enableDiagnostics: false,

    autoCheckUpdates: true
}

const knowledgeKeys = ['dictionaryText', 'replacementRules', 'llmPromptTemplate', 'translationPromptTemplate',
    'ttsTranslatePromptTemplate', 'ttsPreprocessPromptTemplate'] as const
export type KnowledgeFields = Pick<AppSettings, typeof knowledgeKeys[number]>
function knowledgeFields(s: AppSettings): KnowledgeFields {
    return Object.fromEntries(knowledgeKeys.map(key => [key, JSON.parse(JSON.stringify(s[key]))])) as KnowledgeFields
}

export const useSettingsStore = defineStore('settings', () => {
    const settings = ref<AppSettings>({ ...defaultSettings })
    const isLoading = ref(true)
    const saveTimeout = ref<number | null>(null)
    const hotwordSyncInProgress = ref(false)
    const hotwordSyncTimer = ref<number | null>(null)
    const HOTWORD_SYNC_INTERVAL_MS = 5 * 60 * 1000
    const lastHotwordSyncResult = ref<HotwordSyncResult | null>(null)

    let base = knowledgeFields(defaultSettings)
    let applyingRemote = false
    let saves = Promise.resolve()

    function applyKnowledge(remote: KnowledgeFields, seen = base, fromSave = false) {
        applyingRemote = true
        try {
            // A draft still being typed keeps the parent values it was based on.
            for (const key of knowledgeKeys) {
                if (JSON.stringify(settings.value[key]) === JSON.stringify(seen[key])) {
                    Object.assign(settings.value, { [key]: remote[key] })
                    Object.assign(base, { [key]: JSON.parse(JSON.stringify(remote[key])) })
                } else if (fromSave) {
                    Object.assign(base, { [key]: JSON.parse(JSON.stringify(seen[key])) })
                }
            }
        } finally { applyingRemote = false }
    }
    // Load settings from backend
    async function loadSettings() {
        try {
            isLoading.value = true
            const result = await invoke<AppSettings>('get_settings')
            // The backend applies the saved dictation hotkey at startup, and InputSettings
            // applies it when the user changes it, so loading settings does not touch it.
            base = knowledgeFields(result)
            Object.assign(settings.value, result)
        } catch (error) {
            console.error('Failed to load settings:', error)
        } finally {
            isLoading.value = false
        }
    }

    // Save settings to backend (debounced)
    function saveSettings(reportFailure = false) {
        const current = saves.then(async () => {
            const seen = knowledgeFields(settings.value)
            const updated = await invoke<KnowledgeFields>('save_settings', { settings: settings.value, knowledgeBase: base })
            applyKnowledge(updated, seen, true)
        })
        saves = current.catch(error => { console.error('Failed to save settings:', error) })
        return reportFailure ? current : saves
    }

    function cancelPendingSave() {
        if (saveTimeout.value !== null) {
            window.clearTimeout(saveTimeout.value)
            saveTimeout.value = null
        }
    }

    async function forceSaveSettings() {
        cancelPendingSave()
        await saveSettings(true)
    }

    // Debounced save - auto-save after 500ms of no changes
    function debouncedSave() {
        cancelPendingSave()
        saveTimeout.value = window.setTimeout(() => {
            saveSettings()
            saveTimeout.value = null
        }, 500)
    }

    // Watch for changes and auto-save
    watch(settings, () => {
        if (!isLoading.value && !applyingRemote) {
            debouncedSave()
        }
    }, { deep: true, flush: 'sync' })

    watch(
        () => settings.value.enableDiagnostics,
        (enabled, previous) => {
            if (isLoading.value || enabled || previous === undefined) {
                return
            }
            invoke('clear_soniox_debug_overrides').catch((error) => {
                console.error('Failed to clear Soniox debug overrides:', error)
            })
        }
    )

    // Update a single setting
    function updateSetting<K extends keyof AppSettings>(key: K, value: AppSettings[K]) {
        settings.value[key] = value
    }

    function hasHotwordCredentials() {
        return Boolean(settings.value.volcAccessKey && settings.value.volcSecretKey && settings.value.volcAppId)
    }

    // Order this short read with pending saves, but never queue a network request
    // ahead of user edits. A draft can still be newer than the last saved base.
    function refreshHotwords(sameTarget: () => boolean) {
        const refresh = saves.then(async () => {
            const remote = await invoke<AppSettings>('get_settings')
            const local = settings.value
            if (!sameTarget() || local.volcAppId !== remote.volcAppId ||
                local.volcAccessKey !== remote.volcAccessKey || local.volcSecretKey !== remote.volcSecretKey) return
            applyingRemote = true
            try {
                if (local.dictionaryText === base.dictionaryText) {
                    local.dictionaryText = remote.dictionaryText
                    base.dictionaryText = remote.dictionaryText
                }
                local.onlineHotwordId = remote.onlineHotwordId
                local.localHotwordUpdatedAt = remote.localHotwordUpdatedAt
                local.remoteHotwordUpdatedAt = remote.remoteHotwordUpdatedAt
            } finally { applyingRemote = false }
        })
        saves = refresh.catch(error => { console.error('Failed to refresh hotwords:', error) })
        return refresh
    }

    async function runHotwordSync(command: 'sync_hotwords' | 'force_download_hotwords',
        options: { reason?: string; silent?: boolean }) {
        if (hotwordSyncInProgress.value) return null
        if (!hasHotwordCredentials()) {
            if (options.silent) return null
            throw new Error('Please configure Volcengine AK, SK, and App ID first.')
        }

        hotwordSyncInProgress.value = true
        try {
            const { volcAccessKey, volcSecretKey, volcAppId, onlineHotwordId } = settings.value
            const sameTarget = () => settings.value.volcAccessKey === volcAccessKey &&
                settings.value.volcSecretKey === volcSecretKey && settings.value.volcAppId === volcAppId &&
                settings.value.onlineHotwordId === onlineHotwordId
            if (saveTimeout.value !== null) await forceSaveSettings()
            else await saves
            if (!sameTarget()) return null
            // Let the backend see an account switch before the usual 500 ms debounce.
            const stop = watch(sameTarget, () => {
                cancelPendingSave()
                void saveSettings()
            }, { flush: 'sync', once: true })
            const result = await invoke<HotwordSyncResult>(command).finally(stop)
            if (!sameTarget()) return null
            lastHotwordSyncResult.value = result
            if (['downloaded', 'created', 'uploaded'].includes(result.status)) {
                await refreshHotwords(sameTarget)
            }
            return result
        } catch (error) {
            if (options.silent) {
                console.error('Hotwords sync failed:', options.reason ?? command, error)
                return null
            }
            throw error
        } finally {
            hotwordSyncInProgress.value = false
        }
    }

    function syncHotwords(options: { reason?: string; silent?: boolean } = {}) {
        return runHotwordSync('sync_hotwords', options)
    }

    function forceDownloadHotwords(options: { silent?: boolean } = {}) {
        return runHotwordSync('force_download_hotwords', options)
    }

    function startHotwordSyncScheduler() {
        if (hotwordSyncTimer.value !== null) return
        hotwordSyncTimer.value = window.setInterval(() => {
            syncHotwords({ reason: 'interval', silent: true })
        }, HOTWORD_SYNC_INTERVAL_MS)
        syncHotwords({ reason: 'startup', silent: true })
    }

    function stopHotwordSyncScheduler() {
        if (hotwordSyncTimer.value === null) return
        clearInterval(hotwordSyncTimer.value)
        hotwordSyncTimer.value = null
    }

    return {
        settings,
        isLoading,
        loadSettings,
        saveSettings,
        forceSaveSettings,
        applyKnowledge,
        updateSetting,
        syncHotwords,
        forceDownloadHotwords,
        lastHotwordSyncResult,
        startHotwordSyncScheduler,
        stopHotwordSyncScheduler
    }
})

// For fields that need no validation, conversion or changes to other settings.
export function useSetting<K extends keyof AppSettings>(key: K) {
    const store = useSettingsStore()
    return computed<AppSettings[K]>({
        get: () => store.settings[key],
        set: value => store.updateSetting(key, value)
    })
}

if (import.meta.hot) {
    import.meta.hot.accept(acceptHMRUpdate(useSettingsStore, import.meta.hot))
}
