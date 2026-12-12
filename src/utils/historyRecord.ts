import type { HistoryRecord } from '../stores/history'
import { trimTrailingPunctuation } from './text'

// A translate-and-read session: the text is the translation, the original
// is the selection it came from, and there is no recording behind it.
export function isTranslateRead(record: HistoryRecord): boolean {
  return record.mode === 'translate_read'
}

export function isTranslateMode(record: HistoryRecord): boolean {
  return record.mode.startsWith('translate_en') || isTranslateRead(record)
}

export function isFailedRecord(record: HistoryRecord): boolean {
  return record.errorCode !== 0
}

export function hasRecordText(record: HistoryRecord): boolean {
  return record.text.trim().length > 0
}

export function canCompare(record: HistoryRecord) {
  if (isFailedRecord(record)) return false
  if (!record.originalText) return false
  if (!isTranslateMode(record) && !record.aiCorrectionApplied) return false

  const originalProcessed = trimTrailingPunctuation(record.originalText)
  const textProcessed = trimTrailingPunctuation(record.text)

  return originalProcessed !== textProcessed
}

export function resolvedOriginalText(record: HistoryRecord): string | null {
  if (isFailedRecord(record)) {
    return null
  }
  if (record.originalText) {
    return record.originalText
  }
  if (record.llmInvoked && !isTranslateMode(record)) {
    return record.text
  }
  return null
}

export function formatDuration(ms: number): string {
  if (!ms || ms <= 0) return '--'
  const seconds = Math.floor(ms / 1000)
  const minutes = Math.floor(seconds / 60)
  const remainingSeconds = seconds % 60
  return `${minutes}:${remainingSeconds.toString().padStart(2, '0')}`
}
