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
export function buildTtsProviderOptions(t: (key: string) => string) {
  return TTS_PROVIDERS.map(({ value, labelKey }) => ({ value, label: t(labelKey) }))
}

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
