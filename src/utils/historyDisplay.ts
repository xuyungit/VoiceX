import { useI18n } from 'vue-i18n'
import { finalText, type HistoryRecord } from '../stores/history'
import { useSyncStore } from '../stores/sync'
import { hasRecordText, isFailedRecord, isTranslateRead } from './historyRecord'

export function useHistoryDisplay() {
  const { t } = useI18n()
  const syncStore = useSyncStore()

  function formatDevice(record: HistoryRecord): string {
    if (record.sourceDeviceName?.trim()) return record.sourceDeviceName
    const { configured, deviceId } = syncStore.v2Status
    const id = record.sourceDeviceId
    return configured && id && id !== deviceId
      ? t('history.devicePrefix', { id: id.slice(0, 6) })
      : t('common.thisDevice')
  }

  function displayText(record: HistoryRecord): string {
    if (hasRecordText(record)) return finalText(record)
    return isFailedRecord(record) ? t('history.failedPlaceholder') : t('common.notRecorded')
  }

  function failureMessage(record: HistoryRecord): string {
    return record.errorMessage?.trim() || t('history.failedNoReason')
  }

  function modeLabel(record: HistoryRecord): string {
    if (isFailedRecord(record)) return t('history.transcriptionFailed')
    if (isTranslateRead(record)) return t('history.translateRead')
    if (record.mode.startsWith('translate_en')) return t('history.englishTranslation')
    if (record.mode.startsWith('assistant')) return t('history.assistantMode')
    return t('history.plainTranscription')
  }

  return { formatDevice, displayText, failureMessage, modeLabel }
}
