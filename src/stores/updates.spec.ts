import { createPinia, disposePinia } from 'pinia'
import { useUpdatesStore, type UpdateStatus } from './updates'

export async function checkUpdateRepliesCannotOverwriteNewerEvents() {
  const originalWindow = Object.getOwnPropertyDescriptor(globalThis, 'window')
  const pinia = createPinia()
  const latest = { version: '0.22.3', notes: 'Latest', publishedAt: null }
  const offer: UpdateStatus = {
    enabled: true, phase: 'available', revision: 1, downloaded: 0, total: null,
    error: null, lastCheckedAt: 100, available: { ...latest, releases: [latest] }
  }
  const enriched: UpdateStatus = {
    ...offer, revision: 2,
    available: { ...latest, releases: [latest, { ...latest, version: '0.22.2' }] }
  }
  let send!: (event: { payload: UpdateStatus }) => void
  Object.defineProperty(globalThis, 'window', { configurable: true, value: {
    __TAURI_INTERNALS__: {
      transformCallback(handler: typeof send) { send = handler; return 1 },
      async invoke(command: string) {
        if (command === 'plugin:event|listen') return 1
        if (command === 'get_update_status') return { ...offer, phase: 'idle', revision: 0, available: null }
        if (command === 'check_for_update') {
          send({ payload: enriched })
          return offer
        }
        throw new Error(command)
      }
    }
  } })
  try {
    const store = useUpdatesStore(pinia)
    await store.init()
    await store.check()
    if (store.status?.available?.releases?.length !== 2) throw new Error('Late reply lost history')
    send({ payload: { ...offer, revision: 3, phase: 'awaitingPackage', available: null } })
    send({ payload: enriched })
    if (store.hasUpdate || store.working || store.status?.phase !== 'awaitingPackage') {
      throw new Error('Late history revived a withdrawn package')
    }
  } finally {
    disposePinia(pinia)
    if (originalWindow) Object.defineProperty(globalThis, 'window', originalWindow)
    else Reflect.deleteProperty(globalThis, 'window')
  }
}
