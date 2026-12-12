import { onScopeDispose, ref } from 'vue'

/** One playback owner, including the time spent loading its recording. */
export function useAudioPlayback(
  load: (id: string) => Promise<ArrayBuffer | number[]>,
  onError: (error: unknown) => void
) {
  const loading = ref(false)
  const playingId = ref<string | null>(null)
  let generation = 0
  let player: HTMLAudioElement | null = null
  let objectUrl: string | null = null

  function stopPlayback() {
    // Also invalidates pending IPC/play promises and already queued events.
    generation++
    loading.value = false
    playingId.value = null
    if (player) {
      player.onended = null
      player.onerror = null
      player.pause()
      player = null
    }
    if (objectUrl) {
      URL.revokeObjectURL(objectUrl)
      objectUrl = null
    }
  }

  onScopeDispose(stopPlayback)

  async function togglePlayback(id: string) {
    if (playingId.value === id) {
      stopPlayback()
      return
    }

    stopPlayback()
    const request = generation
    // A second click can cancel this recording even before its bytes arrive.
    playingId.value = id
    loading.value = true

    function failed(error: unknown) {
      // Pausing a previous player can reject its pending play promise.
      if (request !== generation) return
      stopPlayback()
      onError(error)
    }

    try {
      // Tauri returns raw bytes over the custom protocol, or a number array
      // when IPC falls back to postMessage.
      const raw = await load(id)
      if (request !== generation) return
      const bytes = raw instanceof ArrayBuffer ? raw : new Uint8Array(raw)
      objectUrl = URL.createObjectURL(new Blob([bytes], { type: 'audio/ogg' }))
      const audio = new Audio(objectUrl)
      player = audio
      audio.onended = () => {
        if (request === generation) stopPlayback()
      }
      audio.onerror = () => failed(audio.error?.message)
      await audio.play()
      if (request === generation) loading.value = false
    } catch (error) {
      failed(error)
    }
  }

  return { playingId, loading, togglePlayback, stopPlayback }
}
