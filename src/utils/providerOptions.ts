import { ASR_MODELS, findAsrModel } from './asrModels'
import type { AppSettings } from '../stores/settings'
import { isWindows } from './platform'

export type AsrProviderValue = AppSettings['asrProviderType']
export type BatchCapableRecognitionMode = 'realtime' | 'batch'
export type PostRecordingBatchRefineValue = 'off' | 'batch_refine'
export type UnifiedAsrPipelineMode = 'realtime' | 'realtime_with_final_pass' | 'batch'
export type ElevenLabsRecognitionMode = AppSettings['elevenlabsRecognitionMode']
export type ElevenLabsPostRecordingRefine = AppSettings['elevenlabsPostRecordingRefine']
export type OpenAiPostRecordingRefine = AppSettings['openaiAsrPostRecordingRefine']
export type ColiRecognitionMode = BatchCapableRecognitionMode
export type ColiPostRecordingRefine = AppSettings['coliFinalRefinementMode']
export type ColiLanguage = AppSettings['coliLanguage']
export const QWEN_BATCH_RECORDING_LIMIT_MINUTES = 5
export const STEPAUDIO_RECORDING_LIMIT_MINUTES = 30

type ProviderOption<T extends string> = {
  label: string
  value: T
  disabled?: boolean
}

type Translate = (key: string) => string

const ASR_PROVIDER_LABEL_KEYS: Array<{
  key: string
  value: Exclude<AsrProviderValue, 'coli'>
  short?: string
}> = [
  { key: 'asr.providerVolcengine', value: 'volcengine', short: 'Volcengine' },
  { key: 'asr.providerGoogle', value: 'google', short: 'Google' },
  { key: 'asr.providerFunAsr', value: 'funasr', short: 'Fun-ASR' },
  { key: 'asr.providerQwen', value: 'qwen', short: 'Qwen' },
  { key: 'asr.providerGemini', value: 'gemini', short: 'Gemini' },
  { key: 'asr.providerCohere', value: 'cohere', short: 'Cohere' },
  { key: 'asr.providerOpenAI', value: 'openai', short: 'OpenAI' },
  { key: 'asr.providerElevenLabs', value: 'elevenlabs', short: 'ElevenLabs' },
  { key: 'asr.providerSoniox', value: 'soniox', short: 'Soniox' },
  { key: 'asr.providerStepAudio', value: 'stepaudio' },
  { key: 'asr.providerMimo', value: 'mimo', short: 'MiMo' },
  { key: 'asr.providerDeepSeek', value: 'deepseek', short: 'DeepSeek' },
  { key: 'asr.providerBaidu', value: 'baidu' },
  { key: 'asr.providerTencent', value: 'tencent' },
  { key: 'asr.providerQwenLocal', value: 'qwen-local' },
  { key: 'asr.providerTranscribeLocal', value: 'transcribe-local' }
]

const ELEVENLABS_RECOGNITION_MODE_LABEL_KEYS: Array<{
  key: string
  value: BatchCapableRecognitionMode
}> = [
  { key: 'asr.batchCapableRecognitionModeRealtime', value: 'realtime' },
  { key: 'asr.batchCapableRecognitionModeBatch', value: 'batch' }
]

const ELEVENLABS_POST_RECORDING_REFINE_LABEL_KEYS: Array<{
  key: string
  value: PostRecordingBatchRefineValue
}> = [
  { key: 'asr.postRecordingBatchRefineOff', value: 'off' },
  { key: 'asr.postRecordingBatchRefineBatch', value: 'batch_refine' }
]

const COLI_POST_RECORDING_REFINE_LABEL_KEYS: Array<{
  key: string
  value: ColiPostRecordingRefine
}> = [
  { key: 'asr.refinementOff', value: 'off' },
  { key: 'asr.refinementSenseVoice', value: 'sensevoice' },
  { key: 'asr.refinementWhisper', value: 'whisper' }
]

const COLI_LANGUAGE_LABEL_KEYS: Array<{ key: string; value: ColiLanguage }> = [
  { key: 'asr.coliLanguageAuto', value: 'auto' },
  { key: 'asr.coliLanguageChinese', value: 'zh' },
  { key: 'asr.coliLanguageEnglish', value: 'en' },
  { key: 'asr.coliLanguageJapanese', value: 'ja' },
  { key: 'asr.coliLanguageKorean', value: 'ko' },
  { key: 'asr.coliLanguageCantonese', value: 'yue' }
]

export const ELEVENLABS_REALTIME_MODEL_OPTIONS = ASR_MODELS
  .filter(model => model.provider === 'elevenlabs' && model.modes.includes('realtime'))
  .map(model => ({ label: model.id, value: model.id }))

export const ELEVENLABS_BATCH_MODEL_OPTIONS = ASR_MODELS
  .filter(model => model.provider === 'elevenlabs' && model.modes.includes('batch'))
  .map(model => ({ label: model.id, value: model.id }))

export function asrProviderLabel(
  provider: AsrProviderValue, t: Translate, format: 'full' | 'short' = 'full'
): string {
  const option = ASR_PROVIDER_LABEL_KEYS.find(option => option.value === provider)
  if (format === 'short' && option?.short) return option.short
  if (option) return t(option.key)
  return provider === 'coli' ? t('asr.providerColi') : provider
}

export function buildAsrProviderOptions(
  t: Translate,
  options: {
    coliLabel?: string
    coliDisabled?: boolean
    qwenLocalLabel?: string
    qwenLocalDisabled?: boolean
  } = {}
): Array<ProviderOption<AsrProviderValue>> {
  return [
    ...ASR_PROVIDER_LABEL_KEYS.map(({ key, value }) =>
      value === 'qwen-local'
        ? {
            label: options.qwenLocalLabel ?? t(isWindows ? 'asr.providerQwenLocalUnsupported' : key),
            value,
            disabled: options.qwenLocalDisabled ?? isWindows
          }
        : {
            label: t(key),
            value
          }
    ),
    {
      label: options.coliLabel ?? t('asr.providerColi'),
      value: 'coli',
      disabled: options.coliDisabled
    }
  ]
}

export function buildElevenLabsRecognitionModeOptions(
  t: Translate
): Array<ProviderOption<ElevenLabsRecognitionMode>> {
  return buildBatchCapableRecognitionModeOptions(t)
}

export function buildOpenAiRecognitionModeOptions(
  t: Translate
): Array<ProviderOption<AppSettings['openaiAsrMode']>> {
  return buildBatchCapableRecognitionModeOptions(t)
}

export function buildColiRecognitionModeOptions(
  t: Translate
): Array<ProviderOption<ColiRecognitionMode>> {
  return buildBatchCapableRecognitionModeOptions(t)
}

export function buildColiLanguageOptions(t: Translate): Array<ProviderOption<ColiLanguage>> {
  return COLI_LANGUAGE_LABEL_KEYS.map(({ key, value }) => ({ label: t(key), value }))
}

export function buildBatchCapableRecognitionModeOptions(
  t: Translate
): Array<ProviderOption<BatchCapableRecognitionMode>> {
  return ELEVENLABS_RECOGNITION_MODE_LABEL_KEYS.map(({ key, value }) => ({
    label: t(key),
    value
  }))
}

export function buildElevenLabsPostRecordingRefineOptions(
  t: Translate
): Array<ProviderOption<ElevenLabsPostRecordingRefine>> {
  return buildPostRecordingBatchRefineOptions(t)
}

export function buildOpenAiPostRecordingRefineOptions(
  t: Translate
): Array<ProviderOption<OpenAiPostRecordingRefine>> {
  return buildPostRecordingBatchRefineOptions(t)
}

export function buildColiPostRecordingRefineOptions(
  t: Translate
): Array<ProviderOption<ColiPostRecordingRefine>> {
  return COLI_POST_RECORDING_REFINE_LABEL_KEYS.map(({ key, value }) => ({
    label: t(key),
    value
  }))
}

export function buildPostRecordingBatchRefineOptions(
  t: Translate
): Array<ProviderOption<PostRecordingBatchRefineValue>> {
  return ELEVENLABS_POST_RECORDING_REFINE_LABEL_KEYS.map(({ key, value }) => ({
    label: t(key),
    value
  }))
}

export function normalizeBatchCapablePostRecordingRefine(
  recognitionMode: BatchCapableRecognitionMode,
  postRecordingRefine: PostRecordingBatchRefineValue
): PostRecordingBatchRefineValue {
  return recognitionMode === 'batch' ? 'off' : postRecordingRefine
}

export function postRecordingBatchRefineEnabled(
  value: PostRecordingBatchRefineValue
): boolean {
  return value === 'batch_refine'
}

export function postRecordingBatchRefineValueFromBoolean(
  enabled: boolean
): PostRecordingBatchRefineValue {
  return enabled ? 'batch_refine' : 'off'
}

export function resolveBatchCapablePipelineMode(
  recognitionMode: BatchCapableRecognitionMode,
  postRecordingRefine: PostRecordingBatchRefineValue
): UnifiedAsrPipelineMode {
  if (recognitionMode === 'batch') {
    return 'batch'
  }
  if (normalizeBatchCapablePostRecordingRefine(recognitionMode, postRecordingRefine) === 'batch_refine') {
    return 'realtime_with_final_pass'
  }
  return 'realtime'
}

export function resolveQwenRecordingHardLimitMinutes(
  recognitionMode: BatchCapableRecognitionMode,
  postRecordingRefineEnabled: boolean
): number | null {
  const pipelineMode = resolveBatchCapablePipelineMode(
    recognitionMode,
    postRecordingBatchRefineValueFromBoolean(postRecordingRefineEnabled)
  )
  return pipelineMode === 'realtime' ? null : QWEN_BATCH_RECORDING_LIMIT_MINUTES
}

export function resolveAsrRecordingHardLimitMinutes(
  settings: Pick<AppSettings,
    'asrProviderType' | 'tencentAsrModel' | 'geminiRecognitionMode' | 'geminiLiveModel' |
    'qwenAsrRecognitionMode' | 'qwenAsrPostRecordingRefine'>
): number | null {
  if (settings.asrProviderType === 'tencent') {
    return findAsrModel('tencent', settings.tencentAsrModel)?.maxRecordingMinutes ?? null
  }
  if (settings.asrProviderType === 'gemini' && settings.geminiRecognitionMode === 'realtime') {
    return findAsrModel('gemini-live', settings.geminiLiveModel)?.maxRecordingMinutes ?? null
  }
  if (settings.asrProviderType === 'deepseek') return 2
  if (settings.asrProviderType === 'stepaudio') {
    return STEPAUDIO_RECORDING_LIMIT_MINUTES
  }

  if (settings.asrProviderType !== 'qwen') {
    return null
  }

  return resolveQwenRecordingHardLimitMinutes(
    settings.qwenAsrRecognitionMode,
    settings.qwenAsrPostRecordingRefine
  )
}

export function exceedsRecordingHardLimit(
  configuredMaxRecordingMinutes: number,
  hardLimitMinutes: number | null
): boolean {
  if (hardLimitMinutes == null) {
    return false
  }

  return configuredMaxRecordingMinutes === 0 || configuredMaxRecordingMinutes > hardLimitMinutes
}

export function normalizeColiPostRecordingRefine(
  recognitionMode: ColiRecognitionMode,
  postRecordingRefine: ColiPostRecordingRefine
): ColiPostRecordingRefine {
  return recognitionMode === 'batch' ? 'off' : postRecordingRefine
}
