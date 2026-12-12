import { defineStore } from 'pinia'
import { computed, ref } from 'vue'
import { invoke } from '@tauri-apps/api/core'
import { listen, type UnlistenFn } from '@tauri-apps/api/event'

export type UpdatePhase =
  | 'idle'
  | 'checking'
  | 'upToDate'
  | 'awaitingPackage'
  | 'available'
  | 'downloading'
  | 'installing'
  | 'error'

export interface ReleaseNoteEntry {
  version: string
  notes: string | null
  publishedAt: number | null
}

export interface AvailableUpdate {
  version: string
  notes: string | null
  publishedAt: number | null
  releases?: ReleaseNoteEntry[]
}

export interface UpdateStatus {
  revision: number
  enabled: boolean
  phase: UpdatePhase
  available: AvailableUpdate | null
  downloaded: number
  total: number | null
  error: string | null
  lastCheckedAt: number | null
}

export type InstallOutcome = 'installed' | 'refreshed' | 'upToDate' | 'awaitingPackage'

// Error codes the backend returns for its own refusals; anything else is the
// updater's message and is shown as is.
export const UPDATE_ERROR_CODES = ['disabled', 'inProgress', 'busy', 'noUpdate'] as const

export const useUpdatesStore = defineStore('updates', () => {
  const status = ref<UpdateStatus | null>(null)
  let unlisten: UnlistenFn | null = null

  const working = computed(() => {
    const phase = status.value?.phase
    return phase === 'checking' || phase === 'downloading' || phase === 'installing'
  })

  const hasUpdate = computed(() => Boolean(status.value?.available))

  // A delayed command reply must not replace newer release notes or progress.
  function applyStatus(next: UpdateStatus) {
    if (!status.value || next.revision > status.value.revision) status.value = next
  }

  async function init() {
    if (!unlisten) {
      unlisten = await listen<UpdateStatus>('update:status', (event) => {
        applyStatus(event.payload)
      })
    }
    applyStatus(await invoke<UpdateStatus>('get_update_status'))
  }

  // Both reject with an error code or message; the status event carries the
  // resulting state, so callers only need to show the rejection.
  async function check() {
    applyStatus(await invoke<UpdateStatus>('check_for_update'))
  }

  // 'refreshed' means a newer version replaced the clicked one; nothing was
  // downloaded and the user reviews its notes before clicking again.
  async function install(expectedVersion: string) {
    return await invoke<InstallOutcome>('install_update', { expectedVersion })
  }

  return { status, working, hasUpdate, init, check, install }
})
