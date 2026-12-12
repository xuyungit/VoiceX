import { createLocalModelSession } from './localModels'

function check(condition: boolean, message: string) {
  if (!condition) throw new Error(message)
}

async function withEvents(
  invoke: (name: string, args: Record<string, unknown>) => unknown,
  run: (emit: (payload: unknown) => void) => Promise<void>
) {
  const original = Object.getOwnPropertyDescriptor(globalThis, 'window')
  let handler: (event: { payload: unknown }) => void
  Object.defineProperty(globalThis, 'window', { configurable: true, value: {
    __TAURI_INTERNALS__: {
      transformCallback(callback: typeof handler) { handler = callback; return 1 },
      async invoke(name: string, args: Record<string, unknown>) { return invoke(name, args) }
    },
    __TAURI_EVENT_PLUGIN_INTERNALS__: { unregisterListener() {} }
  } })
  try {
    await run(payload => handler({ payload }))
  } finally {
    if (original) Object.defineProperty(globalThis, 'window', original)
    else Reflect.deleteProperty(globalThis, 'window')
  }
}

export async function checkLocalModelRefreshAndEvents() {
  const session = createLocalModelSession('qwen', String)
  let listens = 0
  let resolveStatus!: (data: unknown) => void
  await withEvents((name, args) => {
    if (name === 'plugin:event|listen') {
      check(args.event === 'local-models:updated', 'Wrong Qwen listener')
      if (++listens === 1) throw 'listen failed'
      return 1
    }
    if (name === 'get_local_model_status') return new Promise(resolve => { resolveStatus = resolve })
  }, async emit => {
    await session.refresh()
    check(session.error.value === 'listen failed' && !session.loading.value, 'Listen failure must be visible')
    const retry = session.refresh()
    await new Promise(resolve => setTimeout(resolve, 0))
    emit({ source: 'huggingface', engineVersion: 'new' })
    resolveStatus({ source: 'modelscope', engineVersion: 'old' })
    await retry
    check(listens === 2 && !session.error.value, 'Retry must restore the listener')
    check(session.status.value?.engineVersion === 'new' && session.source.value === 'huggingface', 'Stale snapshot')
    session.source.value = 'modelscope'
    emit({ source: 'huggingface' })
    check(session.source.value === 'modelscope', 'Progress reset the selected mirror')
    session.dispose()
  })
}

export async function checkLocalModelLateSubscription() {
  const session = createLocalModelSession('transcribe', String)
  const calls: string[] = []
  await withEvents((name, args) => {
    calls.push(name + '/' + args.event)
    return 1
  }, async emit => {
    const mounting = session.refresh()
    session.dispose()
    await mounting
    emit({ source: 'huggingface' })
    check(!session.status.value && session.source.value === 'hfMirror', 'Disposed session accepted an event')
    check(calls.join(',') === 'plugin:event|listen/transcribe-models:updated,plugin:event|unlisten/transcribe-models:updated',
      'A late listener must detach without starting a status query')
  })
}

export async function checkLocalModelActionRetry() {
  const session = createLocalModelSession('transcribe', String)
  let attempts = 0
  await withEvents((name, args) => {
    if (name === 'plugin:event|listen') return 1
    if (name === 'get_transcribe_model_status') return { source: 'huggingface' }
    if (name === 'download_transcribe_model') {
      check(args.id === 'model' && args.source === 'huggingface' && args.restart === true, 'Wrong download request')
      if (++attempts === 1) throw 'insufficient_space'
    }
  }, async () => {
    await session.refresh()
    await session.download('model', true)
    check(!session.busy.value && session.error.value === 'insufficient_space', 'Download failure must allow retry')
    const retry = session.download('model', true)
    check(session.busy.value && await retry && attempts === 2 && !session.error.value, 'Retry failed')
    session.dispose()
  })
}
