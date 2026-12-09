import type { HistoryRecord } from '../stores/history'

export interface ReTranscribeOriginalView {
  /** Raw ASR recognition text from the original recording, when available. */
  asrText: string | null
  /** Original final text persisted on the history record. */
  finalText: string
  /** True when the original recording succeeded with non-empty final text. */
  hasFinalText: boolean
  /** True when the original ASR result block should be rendered. */
  showAsrBlock: boolean
  /** True when the original final/record block should be rendered. */
  showFinalBlock: boolean
  /** True when LLM was invoked in non-translate mode and made no edits. */
  llmUnchanged: boolean
}

function isTranslateMode(record: HistoryRecord): boolean {
  return record.mode.startsWith('translate_en') || record.mode === 'translate_read'
}

function isFailedRecord(record: HistoryRecord): boolean {
  return record.errorCode !== 0
}

/**
 * Resolves which original comparison blocks to display in the Re-transcribe dialog.
 * Ensures the previous run's raw ASR output is visible alongside (or instead of an
 * identical) original final result so users can directly compare ASR engines.
 */
export function resolveReTranscribeOriginal(record: HistoryRecord): ReTranscribeOriginalView {
  const finalText = record.text
  const hasFinalText = !isFailedRecord(record) && finalText.trim().length > 0

  if (isFailedRecord(record)) {
    return {
      asrText: null,
      finalText,
      hasFinalText: false,
      showAsrBlock: false,
      showFinalBlock: true,
      llmUnchanged: false,
    }
  }

  const rawOriginal = record.originalText?.trim() ? record.originalText : null
  const asrText = rawOriginal ?? (!isTranslateMode(record) && hasFinalText ? finalText : null)
  const sameText = asrText !== null && hasFinalText && asrText.trim() === finalText.trim()
  const llmUnchanged = Boolean(record.llmInvoked && !isTranslateMode(record) && sameText)

  if (asrText !== null && hasFinalText && !sameText) {
    return {
      asrText,
      finalText,
      hasFinalText: true,
      showAsrBlock: true,
      showFinalBlock: true,
      llmUnchanged: false,
    }
  }

  if (asrText !== null) {
    return {
      asrText,
      finalText,
      hasFinalText,
      showAsrBlock: true,
      showFinalBlock: false,
      llmUnchanged,
    }
  }

  return {
    asrText: null,
    finalText,
    hasFinalText,
    showAsrBlock: false,
    showFinalBlock: true,
    llmUnchanged: false,
  }
}
