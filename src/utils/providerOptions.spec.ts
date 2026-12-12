import { createPinia, disposePinia } from 'pinia'
import { computed } from 'vue'
import cases from '../shared/recordingLimits.spec.json'
import { useSettingsStore } from '../stores/settings'
import { exceedsRecordingHardLimit, resolveAsrRecordingHardLimitMinutes } from './providerOptions'

export function checkRecordingLimitHints() {
  const pinia = createPinia()
  try {
    const { settings } = useSettingsStore(pinia)
    const defaults = { ...settings }
    const limit = computed(() => resolveAsrRecordingHardLimitMinutes(settings))
    for (const group of cases) {
      for (const selection of group.settings) {
        Object.assign(settings, defaults, selection)
        if (limit.value !== group.limit) {
          throw new Error(`${JSON.stringify(selection)} expected ${group.limit} minutes, got ${limit.value}`)
        }
        for (const [configured, effective] of group.durations) {
          if (exceedsRecordingHardLimit(configured, limit.value) !== (configured !== effective)) {
            throw new Error(`Incorrect hint for ${JSON.stringify(selection)} at ${configured} minutes`)
          }
        }
      }
    }
  } finally {
    disposePinia(pinia)
  }
}
