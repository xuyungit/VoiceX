import { computed, onScopeDispose, ref } from 'vue'
import { invoke } from '@tauri-apps/api/core'

// The application has one global hook, shared by all four settings.
const busy = ref(false)

export function useHotkeyRecording(
  apply: (storage: string | null) => Promise<void>,
  reportError: (error: unknown) => void
) {
  const request = ref<string | null>(null)
  const recording = computed(() => request.value !== null)

  function cancel() {
    const requestId = request.value
    if (!requestId) return
    // Ignore a key already on its way back, even if it won the race with cancel.
    request.value = null
    void invoke('cancel_hotkey_recording', { requestId }).catch(reportError)
  }
  onScopeDispose(cancel)

  async function record() {
    if (busy.value) return
    const requestId = crypto.randomUUID()
    request.value = requestId
    busy.value = true
    try {
      const result = await invoke<{ storage: string } | null>('record_hotkey', { requestId })
      if (request.value !== requestId || !result) return
      request.value = null
      await apply(result.storage)
    } catch (error) {
      reportError(error)
    } finally {
      request.value = null
      busy.value = false
    }
  }

  return { busy, recording, record, cancel }
}
