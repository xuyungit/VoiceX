import { createPinia, disposePinia } from 'pinia'
import { useSettingsStore, type AppSettings, type KnowledgeFields } from './settings'

function gate() {
  let open!: () => void
  const ready = new Promise<void>(resolve => { open = resolve })
  return { ready, open }
}

async function withSync(
  status: string,
  run: (store: ReturnType<typeof useSettingsStore>, started: ReturnType<typeof gate>,
    response: ReturnType<typeof gate>, db: AppSettings, tick: () => Promise<void>) => Promise<void>
) {
  const pinia = createPinia()
  const previous = Object.getOwnPropertyDescriptor(globalThis, 'window')
  const started = gate()
  const response = gate()
  const store = useSettingsStore(pinia)
  const db: AppSettings = { ...store.settings, volcAccessKey: 'ak', volcSecretKey: 'sk', volcAppId: '1',
    dictionaryText: 'original', maxRecordingMinutes: 5 }
  let calls = 0
  let timer: (() => void) | undefined
  const saved = gate()
  const tick = async () => {
    if (!timer) throw new Error('expected a pending autosave')
    timer()
    await saved.ready
  }
  Object.defineProperty(globalThis, 'window', { configurable: true, value: {
    setTimeout: (callback: () => void, ms: number) => {
      if (ms !== 500) throw new Error('unexpected timer')
      timer = callback
      return 1
    },
    clearTimeout: () => { timer = undefined },
    __TAURI_INTERNALS__: { async invoke(command: string, args: { settings: AppSettings; knowledgeBase: KnowledgeFields }) {
      if (command === 'get_settings') return { ...db }
      if (command === 'save_settings') {
        Object.assign(db, args.settings)
        saved.open()
        return { ...db }
      }
      if (command !== 'sync_hotwords' && command !== 'force_download_hotwords') throw new Error(command)
      started.open()
      await response.ready
      if (db.volcAppId !== '1') return { status: 'skipped' }
      if (status === 'retry' && ++calls === 1) throw new Error('timeout')
      db.dictionaryText = 'remote'
      db.onlineHotwordId = 'new-table'
      db.remoteHotwordUpdatedAt = 'new-version'
      return { status: status === 'retry' ? 'downloaded' : status }
    } }
  } })
  try {
    await store.loadSettings()
    await run(store, started, response, db, tick)
  } finally {
    disposePinia(pinia)
    if (previous) Object.defineProperty(globalThis, 'window', previous)
    else Reflect.deleteProperty(globalThis, 'window')
  }
}

export async function checkHotwordDrafts() {
  for (const action of ['manual', 'auto', 'force']) {
    await withSync('downloaded', async (store, started, response, db, tick) => {
      const sync = action === 'force' ? store.forceDownloadHotwords() : store.syncHotwords({ reason: action })
      await started.ready
      store.updateSetting('maxRecordingMinutes', 10)
      store.updateSetting('dictionaryText', 'draft')
      response.open()
      await sync
      if (store.settings.maxRecordingMinutes !== 10 || store.settings.dictionaryText !== 'draft') {
        throw new Error(action + ' clobbered an unsaved edit')
      }
      await tick()
      if (db.dictionaryText !== 'draft' || db.onlineHotwordId !== 'new-table' || db.maxRecordingMinutes !== 10) {
        throw new Error('autosave reverted the table link or a draft')
      }
    })
  }
}

export async function checkHotwordAccountSwitch() {
  await withSync('downloaded', async (store, started, response, db) => {
    const sync = store.forceDownloadHotwords()
    await started.ready
    store.updateSetting('volcAppId', '2')
    response.open()
    const result = await sync
    if (result !== null || db.volcAppId !== '2' || db.dictionaryText !== 'original' ||
        store.settings.onlineHotwordId || store.lastHotwordSyncResult) {
      throw new Error('a late response crossed an account change during the debounce interval')
    }
  })
}

export async function checkHotwordMetadataAndRetry() {
  for (const status of ['created', 'uploaded', 'downloaded', 'retry']) {
    await withSync(status, async (store, started, response, db) => {
      const sync = store.syncHotwords()
      await started.ready
      store.updateSetting('uiTheme', 'dark')
      response.open()
      if (status === 'retry') {
        await sync.then(() => { throw new Error('timeout swallowed') }, () => {})
        await store.syncHotwords()
      } else await sync
      await store.forceSaveSettings()
      if (db.uiTheme !== 'dark' || db.remoteHotwordUpdatedAt !== 'new-version' ||
          db.onlineHotwordId !== 'new-table' || db.dictionaryText !== 'remote') {
        throw new Error(status + ' reverted newer settings')
      }
    })
  }
}
