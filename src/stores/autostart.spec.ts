import { createPinia, disposePinia } from 'pinia'
import { useAutostartStore } from './autostart'
import type { AutostartState } from '../utils/autostart'

interface Deferred<T> {
  promise: Promise<T>
  resolve: (value: T) => void
  reject: (err: unknown) => void
}

function deferred<T>(): Deferred<T> {
  let resolve!: (value: T) => void
  let reject!: (err: unknown) => void
  const promise = new Promise<T>((res, rej) => {
    resolve = res
    reject = rej
  })
  return { promise, resolve, reject }
}

async function withMockInvoke(
  invoke: (command: string, args?: Record<string, unknown>) => Promise<unknown>,
  run: (store: ReturnType<typeof useAutostartStore>) => Promise<void>
) {
  const originalWindow = Object.getOwnPropertyDescriptor(globalThis, 'window')
  const pinia = createPinia()
  Object.defineProperty(globalThis, 'window', {
    configurable: true,
    value: { __TAURI_INTERNALS__: { invoke } }
  })
  try {
    await run(useAutostartStore(pinia))
  } finally {
    disposePinia(pinia)
    if (originalWindow) Object.defineProperty(globalThis, 'window', originalWindow)
    else Reflect.deleteProperty(globalThis, 'window')
  }
}

function assertEqual<T>(actual: T, expected: T, message: string) {
  if (actual !== expected) {
    throw new Error(`${message} (expected ${String(expected)}, got ${String(actual)})`)
  }
}

export async function checkAutostartDeduplicatesAndRefreshesQuietly() {
  let statusCalls = 0
  let pending = deferred<AutostartState>()
  await withMockInvoke(
    (command) => {
      if (command !== 'autostart_status') throw new Error(command)
      statusCalls++
      return pending.promise
    },
    async (store) => {
      const first = store.refresh()
      const second = store.refresh()
      assertEqual(statusCalls, 1, 'expected 1 in-flight status call')
      assertEqual(store.initialLoading, true, 'first load should report initialLoading')

      pending.resolve('enabled')
      await Promise.all([first, second])
      assertEqual(store.state, 'enabled', 'first load did not settle to enabled')
      assertEqual(store.initialLoading, false, 'initialLoading should clear after first load')

      pending = deferred<AutostartState>()
      const bg = store.refresh()
      assertEqual(store.state, 'enabled', 'background refresh must keep cached state')
      assertEqual(store.initialLoading, false, 'background refresh must not trigger initialLoading')
      pending.resolve('disabled')
      await bg
      assertEqual(store.state, 'disabled', 'background refresh did not apply updated OS state')
      assertEqual(store.error, '', 'background refresh should clear error')
    }
  )
}

export async function checkStaleRefreshCannotOverwriteSetEnabled() {
  const staleRefresh = deferred<AutostartState>()
  await withMockInvoke(
    (command, args) => {
      if (command === 'autostart_status') return staleRefresh.promise
      if (command === 'autostart_set') {
        return Promise.resolve(args?.enabled ? 'enabled' : 'disabled')
      }
      throw new Error(command)
    },
    async (store) => {
      const bg = store.refresh()
      await store.setEnabled(true)
      assertEqual(store.state, 'enabled', 'setEnabled did not update state')

      staleRefresh.resolve('disabled')
      await bg
      assertEqual(store.state, 'enabled', 'stale refresh overwrote newer setEnabled result')
    }
  )
}

export async function checkAutostartRefreshFailureStaysVisible() {
  const originalError = console.error
  console.error = () => {}
  try {
    let shouldFail = false
    await withMockInvoke(
      (command) => {
        if (command !== 'autostart_status') throw new Error(command)
        return shouldFail ? Promise.reject('BTM unavailable') : Promise.resolve('enabled')
      },
      async (store) => {
        await store.refresh()
        assertEqual(store.state, 'enabled', 'initial load failed unexpectedly')

        shouldFail = true
        await store.refresh()
        assertEqual(store.state, null, 'refresh failure must clear cached state')
        if (!store.error.includes('BTM unavailable')) {
          throw new Error('refresh failure must expose the error')
        }
      }
    )
  } finally {
    console.error = originalError
  }
}
