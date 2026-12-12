import { invoke } from '@tauri-apps/api/core'
import { useAudioPlayback } from './audioPlayback'

export function useHistoryPlayback(onError: (error: unknown) => void) {
  return useAudioPlayback(
    recordId => invoke<ArrayBuffer | number[]>('load_history_audio', { recordId }),
    onError
  )
}
