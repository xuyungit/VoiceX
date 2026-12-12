import { createPinia, disposePinia } from 'pinia'
import { effectScope, nextTick, ref } from 'vue'
import { useSettingsStore } from '../stores/settings'
import { useReadingVoices } from './readingVoices'
import { SEED_TTS_2, SEED_TTS_3 } from './ttsOptions'

function check(ok: boolean, message: string) {
  if (!ok) throw new Error(message)
}

export async function checkReadingVoiceRequests() {
  const original = Object.getOwnPropertyDescriptor(globalThis, 'window')
  const scope = effectScope()
  const pinia = createPinia()
  const calls: { provider: string; model?: string; resolve: (result: unknown) => void; reject: (error: string) => void }[] = []
  Object.defineProperty(globalThis, 'window', { configurable: true, value: {
    setTimeout: () => 1, clearTimeout() {},
    __TAURI_INTERNALS__: { invoke(command: string, args: { provider: string, model?: string }) {
      if (command !== 'list_tts_voices') throw new Error(command)
      return new Promise((resolve, reject) => calls.push({ ...args, resolve, reject }))
    } }
  } })
  const flush = () => new Promise(resolve => setTimeout(resolve, 0))
  try {
    const store = useSettingsStore(pinia)
    const list = scope.run(() => useReadingVoices(ref('en-US')))!
    check(!calls.length, 'Wait for persisted settings before requesting voices')
    store.settings.ttsProviderType = 'volcengine'
    store.settings.volcTtsModel = SEED_TTS_2
    store.isLoading = false
    await nextTick()
    check(calls.length === 1 && calls[0].provider === 'volcengine' && calls[0].model === SEED_TTS_2, 'Load only the saved model')
    store.settings.volcTtsModel = SEED_TTS_3
    await nextTick()
    store.settings.aliyunTtsModel = 'cosyvoice-v3.5-flash'
    store.settings.volcTtsPitchV3 = 2
    await nextTick()
    check(calls.length === 2 && calls[1].model === SEED_TTS_3, 'Ignore inactive models and delivery controls')
    store.settings.ttsProviderType = 'aliyun'
    await nextTick()
    check(calls[2].model === 'cosyvoice-v3.5-flash', 'Use the active Aliyun model')
    calls[0].reject('late error')
    await flush()
    check(list.loading.value && !list.error.value, 'A stale error cannot end the new request')
    calls[2].resolve({ customVoiceOnly: true, voices: [] })
    calls[1].resolve({ customVoiceOnly: false, voices: [{ id: 'old' }] })
    await flush()
    check(list.customVoiceOnly.value && !list.voices.value.length, 'Ignore old presets after a switch to custom voices')
    store.settings.ttsProviderType = 'edge'
    await nextTick()
    check(!list.customVoiceOnly.value && calls[3].model === undefined, 'Clear the old custom setting immediately')
    calls[3].reject('offline')
    await flush()
    check(list.error.value === 'offline' && !list.loading.value, 'Show request failures')
    list.refresh()
    await nextTick()
    calls[4].resolve({ customVoiceOnly: false, voices: [{ id: 'new' }] })
    await flush()
    check(list.voices.value[0]?.id === 'new' && !list.error.value, 'Allow retry for the same engine')
    list.refresh()
    await nextTick()
    scope.stop()
    calls[5].reject('closed')
    await flush()
    check(!list.error.value, 'Ignore replies to a closed page')
  } finally {
    scope.stop()
    disposePinia(pinia)
    if (original) Object.defineProperty(globalThis, 'window', original)
    else Reflect.deleteProperty(globalThis, 'window')
  }
}

export function checkReadingVoiceSelections() {
  const pinia = createPinia()
  const scope = effectScope()
  try {
    const { settings } = useSettingsStore(pinia)
    const { readingVoice, translationVoice } = scope.run(() => useReadingVoices(ref('en-US')))!
    settings.ttsProviderType = 'volcengine'
    settings.volcTtsModel = SEED_TTS_2
    settings.ttsTranslateVoiceOverrides = { volcengine: 'saved', edge: 'Aria' }
    readingVoice.value = 'speaker2'
    settings.volcTtsModel = SEED_TTS_3
    check(!translationVoice.value, 'Do not inherit a 2.0 translation voice')
    readingVoice.value = 'speaker3'
    translationVoice.value = 'translate3'
    settings.ttsProviderType = 'aliyun'
    settings.aliyunTtsModel = 'cosyvoice-v3.5-flash'
    readingVoice.value = 'custom-read'
    translationVoice.value = 'custom-translate'
    check(settings.aliyunTtsVoiceCosyVoiceV35 === 'custom-read', 'Store a typed voice in the active model')
    translationVoice.value = ' '
    check(!('aliyun:cosyvoice-v3.5-flash' in settings.ttsTranslateVoiceOverrides), 'Clear only the selected override')
    settings.ttsProviderType = 'volcengine'
    check(readingVoice.value === 'speaker3' && translationVoice.value === 'translate3', 'Restore the 3.0 voices')
    settings.volcTtsModel = SEED_TTS_2
    check(readingVoice.value === 'speaker2' && translationVoice.value === 'saved', 'Preserve the old 2.0 slot')
    check(settings.ttsTranslateVoiceOverrides.edge === 'Aria', 'Keep other engines intact')
  } finally {
    scope.stop()
    disposePinia(pinia)
  }
}
