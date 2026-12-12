import { computed, ref, shallowRef, watch } from 'vue'
import { invoke } from '@tauri-apps/api/core'
import { useSettingsStore } from '../stores/settings'
import { isMacOS } from './platform'
import { readingVoiceSource } from './ttsOptions'
import type { TtsVoice } from './ttsVoices'

interface VoiceList {
  voices: TtsVoice[]
  customVoiceOnly: boolean
}

// The ordinary and translated pickers must always describe the same request.
export function useReadingVoices() {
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

  return {
    source, unavailable, loading, error,
    voices: computed(() => list.value?.voices ?? []),
    customVoiceOnly: computed(() => list.value?.customVoiceOnly ?? false),
    refresh: () => { revision.value++ },
  }
}
