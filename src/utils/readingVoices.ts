import { computed, ref, shallowRef, watch, type Ref } from 'vue'
import { invoke } from '@tauri-apps/api/core'
import { useSettingsStore } from '../stores/settings'
import { isMacOS } from './platform'
import { readingControls, readingVoiceSource, SEED_TTS_3, translationVoiceKey } from './ttsOptions'
import { buildTtsVoiceOptions, type TtsVoice } from './ttsVoices'

interface VoiceList {
  voices: TtsVoice[]
  customVoiceOnly: boolean
}

// The ordinary and translated pickers must always describe the same request.
export function useReadingVoices(locale: Ref<string>) {
  const store = useSettingsStore()
  const source = computed(() => readingVoiceSource(store.settings))
  const unavailable = computed(() => !isMacOS && source.value.provider === 'system')
  const list = shallowRef<VoiceList>()
  const loading = ref(false)
  const error = ref('')
  const revision = ref(0)

  watch([source, () => store.isLoading, revision], async ([request, initialLoad], _, onCleanup) => {
    list.value = undefined
    error.value = ''
    loading.value = !unavailable.value
    // The route can mount before App.vue has read the saved engine.
    if (initialLoad || unavailable.value) return

    let current = true
    onCleanup(() => { current = false })
    try {
      const result = await invoke<VoiceList>('list_tts_voices', request)
      if (current) list.value = result
    } catch (reason) {
      if (current) error.value = reason instanceof Error ? reason.message : String(reason)
    } finally {
      if (current) loading.value = false
    }
  }, { immediate: true })

  const voices = computed(() => list.value?.voices ?? [])
  const controls = computed(() => readingControls(store.settings))
  const readingVoice = computed({
    get: () => store.settings[controls.value.voice],
    set: (value: string) => store.updateSetting(controls.value.voice, value)
  })
  const translationKey = computed(() => translationVoiceKey(source.value))
  const translationVoice = computed({
    get: () => store.settings.ttsTranslateVoiceOverrides[translationKey.value] ?? '',
    set: (value: string) => {
      const overrides = { ...store.settings.ttsTranslateVoiceOverrides }
      if (value.trim()) overrides[translationKey.value] = value
      else delete overrides[translationKey.value]
      store.updateSetting('ttsTranslateVoiceOverrides', overrides)
    }
  })

  return {
    source, unavailable, loading, error, voices, controls, readingVoice, translationVoice,
    isSeed3: computed(() => source.value.model === SEED_TTS_3),
    isCloud: computed(() => source.value.provider !== 'system'),
    isEdge: computed(() => source.value.provider === 'edge'),
    options: computed(() => buildTtsVoiceOptions(voices.value, source.value.provider, locale.value)),
    customVoiceOnly: computed(() => list.value?.customVoiceOnly ?? false),
    refresh: () => { revision.value++ },
  }
}

export type ReadingVoices = ReturnType<typeof useReadingVoices>
