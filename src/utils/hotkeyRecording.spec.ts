import { effectScope } from 'vue'
import { useHotkeyRecording } from './hotkeyRecording'

export async function checkHotkeyRecording() {
  const original = Object.getOwnPropertyDescriptor(globalThis, 'window')
  const scope = effectScope()
  const keys: string[] = []
  const errors: unknown[] = []
  const requests: string[] = []
  const cancelled: string[] = []
  let finish!: (result: { storage: string } | null) => void
  let fail!: (error: Error) => void
  Object.defineProperty(globalThis, 'window', { configurable: true, value: {
    __TAURI_INTERNALS__: { invoke(command: string, { requestId }: { requestId: string }) {
      if (command === 'cancel_hotkey_recording') {
        cancelled.push(requestId)
        return Promise.resolve()
      }
      if (command !== 'record_hotkey') throw new Error(command)
      requests.push(requestId)
      return new Promise((resolve, reject) => { finish = resolve; fail = reject })
    } }
  } })

  try {
    const field = () => useHotkeyRecording(async key => { if (key) keys.push(key) }, e => errors.push(e))
    const [first, second] = scope.run(() => [field(), field()])!
    const capture = first.record()
    const duplicate = second.record()
    if (requests.length !== 1 || !first.recording.value || second.recording.value) {
      throw new Error('Only one field can own the global recording')
    }
    first.cancel()
    finish({ storage: '60|0|0' })
    await Promise.all([capture, duplicate])
    if (keys.length || cancelled[0] !== requests[0]) throw new Error('A late key survived cancellation')

    const timeout = new Error('timeout')
    const waiting = second.record()
    fail(timeout)
    await waiting
    if (errors[0] !== timeout || second.busy.value || keys.length) throw new Error('Timeout must allow retry')

    const retry = second.record()
    finish({ storage: '82|2304|0' })
    await retry
    const leaving = first.record()
    scope.stop()
    finish({ storage: '65|4096|0' })
    await leaving
    if (keys.join() !== '82|2304|0' || cancelled[1] !== requests[3] || first.busy.value) {
      throw new Error('Leaving the page must cancel only the pending key')
    }
  } finally {
    scope.stop()
    if (original) Object.defineProperty(globalThis, 'window', original)
    else Reflect.deleteProperty(globalThis, 'window')
  }
}
