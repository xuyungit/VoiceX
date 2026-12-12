import { ref, shallowRef } from 'vue'
import { invoke } from '@tauri-apps/api/core'
import { listen, type UnlistenFn } from '@tauri-apps/api/event'
import type { LocalModelsStatus, ModelDownloadSource } from '../types/localModels'

const engines = {
  qwen: {
    event: 'local-models:updated',
    status: 'get_local_model_status',
    download: 'download_local_model',
    pause: 'pause_local_model_download',
    remove: 'delete_local_model',
    mirror: 'modelscope'
  },
  transcribe: {
    event: 'transcribe-models:updated',
    status: 'get_transcribe_model_status',
    download: 'download_transcribe_model',
    pause: 'pause_transcribe_model_download',
    remove: 'delete_transcribe_model',
    mirror: 'hfMirror'
  }
} as const

export type LocalEngine = keyof typeof engines

export function createLocalModelSession(engine: LocalEngine, message: (reason: unknown) => string) {
  const commands = engines[engine]
  const status = shallowRef<LocalModelsStatus | null>(null)
  const source = ref<ModelDownloadSource>(commands.mirror)
  const error = ref('')
  const loading = ref(true)
  const busy = ref(false)
  let disposed = false
  let generation = 0
  let subscribing = false
  let unlisten: UnlistenFn | undefined

  function apply(next: LocalModelsStatus) {
    // Only the first snapshot initializes the picker. Progress must not undo an unsaved choice.
    if (!status.value) source.value = next.source
    status.value = next
    loading.value = false
  }

  async function refresh() {
    if (disposed || subscribing) return
    const request = ++generation
    error.value = ''
    try {
      if (!unlisten) {
        subscribing = true
        const stop = await listen<LocalModelsStatus>(commands.event, event => {
          if (disposed) return
          generation++
          apply(event.payload)
        })
        subscribing = false
        if (disposed) { stop(); return }
        unlisten = stop
        if (request !== generation) return
      }
      const next = await invoke<LocalModelsStatus>(commands.status)
      if (disposed || request !== generation) return
      apply(next)
    } catch (reason) {
      subscribing = false
      if (!disposed && request === generation) {
        error.value = message(reason)
        loading.value = false
      }
    }
  }

  async function run(command: string, args: Record<string, unknown>) {
    if (disposed) return false
    busy.value = true
    error.value = ''
    try {
      await invoke(command, args)
      await refresh()
      return true
    } catch (reason) {
      if (!disposed) error.value = message(reason)
      return false
    } finally {
      busy.value = false
    }
  }

  function dispose() {
    disposed = true
    unlisten?.()
  }

  return {
    status, source, error, loading, busy, refresh, dispose,
    download: (id: string, restart = false) => run(commands.download, { id, source: source.value, restart }),
    pause: (id: string) => run(commands.pause, { id }),
    remove: (id: string, partialOnly: boolean) => run(commands.remove, { id, partialOnly })
  }
}
