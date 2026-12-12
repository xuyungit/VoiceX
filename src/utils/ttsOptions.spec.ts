import {
  buildAliyunModelOptions, buildTtsProviderOptions, TTS_API_KEYS, readingControls, readingVoiceSource, translationVoiceKey,
  SEED_TTS_2, SEED_TTS_3, TTS_PROVIDERS,
} from './ttsOptions'
import readingOptions from '../shared/readingOptions.json'

export function checkReadingControls() {
  const base = { volcTtsModel: SEED_TTS_2, aliyunTtsModel: 'qwen-audio-3.1-tts-flash' } as const
  for (const { value } of TTS_PROVIDERS) {
    const controls = readingControls({ ...base, ttsProviderType: value })
    const prefix = value === 'volcengine' ? 'volc' : value
    const rate = ['deepseek', 'mimo'].includes(value) ? null : prefix + 'TtsRate'
    const source = readingVoiceSource({ ...base, ttsProviderType: value })
    const key = value === 'aliyun' ? 'aliyun:' + base.aliyunTtsModel : value
    if (translationVoiceKey(source) !== key) throw new Error('Incorrect translation voice key for ' + value)
    if (controls.rate !== rate || controls.volume !== prefix + 'TtsVolume') {
      throw new Error('Incorrect reading controls for ' + value)
    }
  }
  const seed = { ...base, ttsProviderType: 'volcengine' } as const
  const seed3 = readingVoiceSource({ ...seed, volcTtsModel: SEED_TTS_3 })
  if (translationVoiceKey(seed3) !== 'volcengine:doubao-seed-tts-3.0') throw new Error('Missing Seed 3.0 slot')
  if (readingControls(seed).voice !== 'volcTtsSpeaker' ||
      readingControls({ ...seed, volcTtsModel: SEED_TTS_3 }).voice !== 'volcTtsSpeakerV3') {
    throw new Error('Seed models must keep their own voice fields')
  }
}

export function checkAliyunPicker() {
  const options = buildAliyunModelOptions(key => key)
  const voices = new Set<string>()
  for (const id of Object.keys(readingOptions.aliyunModels) as Array<keyof typeof readingOptions.aliyunModels>) {
    const fields = readingControls({ ttsProviderType: 'aliyun', aliyunTtsModel: id, volcTtsModel: SEED_TTS_2 })
    voices.add(fields.voice)
    if (!options.some(option => option.value === id)) throw new Error('Missing model ' + id)
  }
  if (voices.size !== options.length) throw new Error('Aliyun models must not share voice fields')
}

export function checkReadingProviderChoices() {
  const system = (mac: boolean, selected: 'edge' | 'system') =>
    buildTtsProviderOptions(key => key, mac, selected).find(option => option.value === 'system')!
  if (system(true, 'edge').disabled || !system(false, 'edge').disabled || system(false, 'system').disabled) {
    throw new Error('Windows must display a saved system choice but not offer it when switching engines')
  }
  for (const { value } of TTS_PROVIDERS) {
    const key = TTS_API_KEYS[value]
    const expected = value === 'deepseek' ? 'llmDeepseekApiKey'
      : value === 'volcengine' ? 'volcTtsApiKey'
      : value === 'system' || value === 'edge' ? undefined : value + 'TtsApiKey'
    if (key?.field !== expected) throw new Error('Wrong API credential for ' + value)
  }
}
