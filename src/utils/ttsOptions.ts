import type { AppSettings } from '../stores/settings'
import readingOptions from '../shared/readingOptions.json'
import volcTtsVoices from '../shared/volcTtsVoices.json'

// Shared provider identities for persisted settings and reading controls.
export const TTS_PROVIDERS = [
  { value: 'system', labelKey: 'reading.providerSystem' },
  { value: 'volcengine', labelKey: 'reading.providerVolcengine' },
  { value: 'aliyun', labelKey: 'reading.providerAliyun' },
  { value: 'mimo', labelKey: 'reading.providerMimo' },
  { value: 'deepseek', labelKey: 'reading.providerDeepSeek' },
  { value: 'azure', labelKey: 'reading.providerAzure' },
  { value: 'edge', labelKey: 'reading.providerEdge' }
] as const

export type TtsProviderValue = typeof TTS_PROVIDERS[number]['value']
export function buildTtsProviderOptions(t: (key: string) => string, systemSupported: boolean, current: TtsProviderValue) {
  return TTS_PROVIDERS.map(({ value, labelKey }) => {
    if (value === 'system' && !systemSupported) {
      // An existing macOS choice must remain visible on Windows.
      return { value, label: t('reading.providerSystemUnsupported'), disabled: current !== 'system' }
    }
    return { value, label: t(labelKey) }
  })
}

type ApiKeyField = {
  field: Extract<keyof AppSettings, `${string}ApiKey`>
  label: string
  help: string
  placeholder: string | null
}

export const TTS_API_KEYS = {
  system: null,
  edge: null,
  volcengine: {
    field: 'volcTtsApiKey', label: 'reading.volcApiKey',
    help: 'reading.volcApiKeyNote', placeholder: 'reading.volcApiKeyPlaceholder',
  },
  aliyun: {
    field: 'aliyunTtsApiKey', label: 'reading.aliyunApiKey',
    help: 'reading.aliyunApiKeyNote', placeholder: null,
  },
  mimo: {
    field: 'mimoTtsApiKey', label: 'reading.mimoApiKey',
    help: 'reading.mimoApiKeyNote', placeholder: 'reading.mimoApiKeyPlaceholder',
  },
  deepseek: {
    field: 'llmDeepseekApiKey', label: 'reading.deepseekApiKey',
    help: 'reading.deepseekApiKeyNote', placeholder: null,
  },
  azure: {
    field: 'azureTtsApiKey', label: 'reading.azureApiKey',
    help: 'reading.azureApiKeyNote', placeholder: 'reading.azureApiKeyPlaceholder',
  },
} as const satisfies Record<TtsProviderValue, ApiKeyField | null>

export const SEED_TTS_2 = 'seed-tts-2.0'
export const SEED_TTS_3 = 'doubao-seed-tts-3.0'
export type SeedTtsModel = keyof typeof volcTtsVoices
export const seedTtsModels = [
  { label: 'Seed-TTS 3.0', value: SEED_TTS_3 },
  { label: 'Seed-TTS 2.0', value: SEED_TTS_2 }
]
export function defaultSeedVoice(model: SeedTtsModel) {
  return volcTtsVoices[model][0][0]
}

export type AliyunModel = keyof typeof readingOptions.aliyunModels
type AliyunVoiceKey = Extract<keyof AppSettings, `aliyunTtsVoice${string}`>

export function buildAliyunModelOptions(t: (key: string) => string) {
  return Object.entries(readingOptions.aliyunModels).map(([value, { label }]) => ({ value, label: t(label) }))
}

// Keep the Qwen3 slot for unknown stored IDs, matching aliyun::spec_for.
export function aliyunModelSpec(id: AliyunModel) {
  const models = readingOptions.aliyunModels
  return Object.prototype.hasOwnProperty.call(models, id) ? models[id] : models['qwen3-tts-flash']
}

type ReadingEngine = Pick<AppSettings, 'ttsProviderType' | 'volcTtsModel' | 'aliyunTtsModel'>

// Pass the active model explicitly: the backend may still have the last debounced save.
export function readingVoiceSource(settings: ReadingEngine) {
  const provider = settings.ttsProviderType
  const model = provider === 'volcengine' ? settings.volcTtsModel
    : provider === 'aliyun' ? settings.aliyunTtsModel : undefined
  return { provider, model }
}

// Match controller::translate_voice_key, including the original Seed 2.0 slot.
export function translationVoiceKey({ provider, model }: ReturnType<typeof readingVoiceSource>) {
  return provider === 'aliyun' || (provider === 'volcengine' && model === SEED_TTS_3)
    ? provider + ':' + model : provider
}

// The same keys drive the slider visibility, displayed values and writes.
// Edge and Seed 3 use their own pitch units, independent of system pitch.
export function readingControls(settings: ReadingEngine) {
  switch (settings.ttsProviderType) {
    case 'volcengine':
      return {
        voice: settings.volcTtsModel === SEED_TTS_3 ? 'volcTtsSpeakerV3' : 'volcTtsSpeaker',
        rate: 'volcTtsRate', volume: 'volcTtsVolume'
      } as const
    case 'aliyun':
      return {
        voice: aliyunModelSpec(settings.aliyunTtsModel).voice as AliyunVoiceKey,
        rate: 'aliyunTtsRate', volume: 'aliyunTtsVolume'
      } as const
    case 'mimo':
      return { voice: 'mimoTtsVoice', rate: null, volume: 'mimoTtsVolume' } as const
    case 'deepseek':
      return { voice: 'deepseekTtsVoice', rate: null, volume: 'deepseekTtsVolume' } as const
    case 'azure':
      return { voice: 'azureTtsVoice', rate: 'azureTtsRate', volume: 'azureTtsVolume' } as const
    case 'edge':
      return { voice: 'edgeTtsVoice', rate: 'edgeTtsRate', volume: 'edgeTtsVolume' } as const
    default:
      return { voice: 'systemTtsVoiceId', rate: 'systemTtsRate', volume: 'systemTtsVolume' } as const
  }
}
