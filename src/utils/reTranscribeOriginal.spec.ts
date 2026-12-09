import type { HistoryRecord } from '../stores/history'
import { resolveReTranscribeOriginal } from './reTranscribeOriginal'

function assertEqual<T>(actual: T, expected: T, label?: string) {
  if (actual !== expected) {
    throw new Error(
      `${label ? label + ': ' : ''}expected ${JSON.stringify(expected)}, got ${JSON.stringify(actual)}`,
    )
  }
}

function makeRecord(overrides: Partial<HistoryRecord> = {}): HistoryRecord {
  return {
    id: 'rec-1',
    timestamp: '2026-12-09T10:00:00Z',
    text: 'Final corrected text.',
    originalText: null,
    aiCorrectionApplied: false,
    llmInvoked: false,
    mode: 'push_to_talk',
    durationMs: 3200,
    audioPath: '/tmp/rec-1.ogg',
    isFinal: true,
    errorCode: 0,
    errorMessage: null,
    sourceDeviceId: null,
    sourceDeviceName: null,
    asrModelName: 'Qwen3-ASR 0.6B',
    llmModelName: null,
    editedText: null,
    targetAppPlatform: null,
    targetAppKey: null,
    targetAppName: null,
    ...overrides,
  }
}

export function checkReTranscribeOriginalShowsBothAsrAndFinalWhenCorrected() {
  const view = resolveReTranscribeOriginal(
    makeRecord({
      originalText: 'raw asr text',
      text: 'Final corrected text.',
      aiCorrectionApplied: true,
      llmInvoked: true,
      llmModelName: 'DeepSeek',
    }),
  )
  assertEqual(view.asrText, 'raw asr text')
  assertEqual(view.finalText, 'Final corrected text.')
  assertEqual(view.showAsrBlock, true)
  assertEqual(view.showFinalBlock, true)
  assertEqual(view.llmUnchanged, false)
}

export function checkReTranscribeOriginalDeduplicatesWhenLlmMadeNoChanges() {
  const view = resolveReTranscribeOriginal(
    makeRecord({
      originalText: null,
      text: 'Same text from ASR.',
      aiCorrectionApplied: false,
      llmInvoked: true,
      llmModelName: 'DeepSeek',
    }),
  )
  assertEqual(view.asrText, 'Same text from ASR.')
  assertEqual(view.showAsrBlock, true)
  assertEqual(view.showFinalBlock, false)
  assertEqual(view.llmUnchanged, true)
}

export function checkReTranscribeOriginalShowsAsrOnlyWhenNoLlmAndUnchanged() {
  const view = resolveReTranscribeOriginal(
    makeRecord({
      originalText: null,
      text: 'Plain ASR output.',
      llmInvoked: false,
    }),
  )
  assertEqual(view.asrText, 'Plain ASR output.')
  assertEqual(view.showAsrBlock, true)
  assertEqual(view.showFinalBlock, false)
  assertEqual(view.llmUnchanged, false)
}

export function checkReTranscribeOriginalHandlesTranslateModeWithAndWithoutSource() {
  const withSource = resolveReTranscribeOriginal(
    makeRecord({
      mode: 'translate_en_push_to_talk',
      originalText: '你好世界',
      text: 'Hello world.',
      llmInvoked: true,
      llmModelName: 'DeepSeek',
    }),
  )
  assertEqual(withSource.asrText, '你好世界')
  assertEqual(withSource.showAsrBlock, true)
  assertEqual(withSource.showFinalBlock, true)

  const withoutSource = resolveReTranscribeOriginal(
    makeRecord({
      mode: 'translate_en_push_to_talk',
      originalText: null,
      text: 'Hello world.',
      llmInvoked: true,
      llmModelName: 'DeepSeek',
    }),
  )
  assertEqual(withoutSource.asrText, null)
  assertEqual(withoutSource.showAsrBlock, false)
  assertEqual(withoutSource.showFinalBlock, true)
}

export function checkReTranscribeOriginalHandlesFailedRecord() {
  const view = resolveReTranscribeOriginal(
    makeRecord({
      text: '',
      originalText: null,
      errorCode: 1,
      errorMessage: 'ASR timeout',
    }),
  )
  assertEqual(view.asrText, null)
  assertEqual(view.hasFinalText, false)
  assertEqual(view.showAsrBlock, false)
  assertEqual(view.showFinalBlock, true)
}
