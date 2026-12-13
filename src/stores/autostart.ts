import { defineStore } from 'pinia'
import { computed, ref } from 'vue'
import { invoke } from '@tauri-apps/api/core'
import type { AutostartState } from '../utils/autostart'

// Keeps the last OS-reported launch-at-login state across page visits so
// opening General Settings renders immediately while refreshing in the background.
export const useAutostartStore = defineStore('autostart', () => {
  const state = ref<AutostartState | null>(null)
  const loading = ref(false)
  const saving = ref(false)
  const error = ref('')

  // Only show the switch spinner before the first value arrives (or while
  // retrying after an error); background refreshes on revisit stay quiet.
  const initialLoading = computed(() => loading.value && state.value === null)

  let latestRequest = 0
  let inFlightRefresh: Promise<void> | null = null

  function refresh(): Promise<void> {
    if (saving.value) return Promise.resolve()
    if (inFlightRefresh) return inFlightRefresh

    const request = ++latestRequest
    loading.value = true

    const task = invoke<AutostartState>('autostart_status')
      .then((next) => {
        if (request !== latestRequest) return
        state.value = next
        error.value = ''
      })
      .catch((err) => {
        if (request !== latestRequest) return
        state.value = null
        error.value = String(err)
        console.error('[autostart] status failed:', err)
      })
      .finally(() => {
        if (inFlightRefresh === task) inFlightRefresh = null
        if (request === latestRequest) loading.value = false
      })

    inFlightRefresh = task
    return task
  }

  async function setEnabled(enabled: boolean): Promise<void> {
    const request = ++latestRequest
    inFlightRefresh = null
    loading.value = false
    saving.value = true
    try {
      const next = await invoke<AutostartState>('autostart_set', { enabled })
      if (request === latestRequest) {
        state.value = next
        error.value = ''
      }
    } finally {
      if (request === latestRequest) saving.value = false
    }
  }

  return { state, loading, initialLoading, saving, error, refresh, setEnabled }
})
