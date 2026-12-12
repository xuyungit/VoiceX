<script setup lang="ts">
import { computed } from 'vue'
import { NButton, useMessage } from 'naive-ui'
import { useI18n } from 'vue-i18n'
import { finalText, useHistoryStore, type HistoryRecord } from '../stores/history'
import { createCopyText } from '../utils/clipboard'
import { useHistoryDisplay } from '../utils/historyDisplay'
import { useHistoryEditConflicts } from '../utils/historyEditConflicts'
import {
  canCompare, formatDuration, hasRecordText, isFailedRecord,
  isTranslateMode, isTranslateRead, resolvedOriginalText,
} from '../utils/historyRecord'
import AppIcon from './AppIcon.vue'

const props = defineProps<{ record: HistoryRecord }>()
const historyStore = useHistoryStore()
const { t, locale } = useI18n()
const message = useMessage()
const copyText = createCopyText(message, t)
const { formatDevice, displayText, failureMessage, modeLabel } = useHistoryDisplay()
const { alternatives, resolving, resolve } = useHistoryEditConflicts(props.record)
const original = computed(() => resolvedOriginalText(props.record))

async function resolveEditConflict(chosenText: string | null) {
  try {
    if (!(await resolve(chosenText))) return
    message.success(t('history.editConflictResolved'))
    await historyStore.loadHistory(true)
  } catch (err) {
    message.error(String(err))
  }
}

function formatDateTime(timestamp: string): string {
  const date = new Date(timestamp)
  return date.toLocaleString(locale.value, {
    year: 'numeric',
    month: '2-digit',
    day: '2-digit',
    hour: '2-digit',
    minute: '2-digit',
    second: '2-digit',
    hour12: false
  })
}

function modelLabel(value: string | null): string {
  return value?.trim() || t('common.notRecorded')
}

// Nothing was recognised for a translate-and-read; showing "not recorded"
// there would read as a missing value rather than an inapplicable one.
function asrModelLabel(record: HistoryRecord): string {
  return isTranslateRead(record) ? t('common.none') : modelLabel(record.asrModelName)
}

function originalHeading(record: HistoryRecord): string {
  return isTranslateRead(record) ? t('history.sourceText') : t('history.originalRecognition')
}

function llmModelLabel(record: HistoryRecord): string {
  return !isFailedRecord(record) && record.llmInvoked ? modelLabel(record.llmModelName) : t('common.none')
}

function showNoCorrectionTag(record: HistoryRecord): boolean {
  return record.llmInvoked && !isTranslateMode(record) && !canCompare(record)
}
</script>

<template>
  <div class="detail-panel">
    <div class="detail-summary">
      <div class="detail-summary-row">
        <span class="detail-item" :title="formatDateTime(record.timestamp)">
          <svg viewBox="0 0 24 24" fill="currentColor" width="14" height="14" aria-hidden="true">
            <path d="M19 4h-1V2h-2v2H8V2H6v2H5a2 2 0 0 0-2 2v13a2 2 0 0 0 2 2h14a2 2 0 0 0 2-2V6a2 2 0 0 0-2-2zm0 15H5V10h14v9zm0-11H5V6h14v2z" />
          </svg>
          <span class="detail-text">{{ formatDateTime(record.timestamp) }}</span>
        </span>
        <span class="detail-item" :title="formatDevice(record)">
          <svg viewBox="0 0 24 24" fill="currentColor" width="14" height="14" aria-hidden="true">
            <path d="M4 6h16a1 1 0 0 1 1 1v10H3V7a1 1 0 0 1 1-1zm-1 13h18v1H3v-1z" />
          </svg>
          <span class="detail-text">{{ formatDevice(record) }}</span>
        </span>
        <span v-if="record.targetAppName" class="detail-item" :title="`${t('history.targetAppLabel')}: ${record.targetAppName}`">
          <AppIcon
            :platform="record.targetAppPlatform"
            :app-key="record.targetAppKey"
            :app-name="record.targetAppName"
            size="xs"
            fallback="window-svg"
          />
          <span class="detail-text">{{ record.targetAppName }}</span>
        </span>
        <span class="detail-item" :title="modeLabel(record)">
          <svg viewBox="0 0 24 24" fill="currentColor" width="14" height="14" aria-hidden="true">
            <path d="M12 3 1 9l11 6 9-4.91V17h2V9L12 3zm0 9.82L5.04 9 12 5.18 18.96 9 12 12.82zM5 13.18l7 3.82 7-3.82V17l-7 4-7-4v-3.82z" />
          </svg>
          <span class="detail-text">{{ modeLabel(record) }}</span>
        </span>
        <span class="detail-item" :title="formatDuration(record.durationMs)">
          <svg viewBox="0 0 24 24" fill="currentColor" width="14" height="14" aria-hidden="true">
            <path d="M12 1a11 11 0 1 0 11 11A11 11 0 0 0 12 1zm1 11.41 3.29 3.3-1.41 1.41L11 13V6h2z" />
          </svg>
          <span class="detail-text">{{ formatDuration(record.durationMs) }}</span>
        </span>
      </div>
      <div class="detail-summary-row detail-summary-models">
        <span class="detail-item detail-item-model" :title="`ASR ${asrModelLabel(record)}`">
          <svg viewBox="0 0 24 24" fill="currentColor" width="14" height="14" aria-hidden="true">
            <path d="M12 14a3 3 0 0 0 3-3V6a3 3 0 0 0-6 0v5a3 3 0 0 0 3 3zm5-3a5 5 0 0 1-10 0H5a7 7 0 0 0 6 6.92V21h2v-3.08A7 7 0 0 0 19 11z" />
          </svg>
          <span class="detail-text">{{ asrModelLabel(record) }}</span>
        </span>
        <span class="detail-item detail-item-model" :title="`LLM ${llmModelLabel(record)}`">
          <svg viewBox="0 0 24 24" fill="currentColor" width="14" height="14" aria-hidden="true">
            <path d="M12 2 4 6v6c0 5 3.4 9.74 8 11 4.6-1.26 8-6 8-11V6l-8-4zm-1 15-4-4 1.41-1.41L11 14.17l4.59-4.58L17 11l-6 6z" />
          </svg>
          <span class="detail-text">{{ llmModelLabel(record) }}</span>
        </span>
      </div>
    </div>

    <div class="detail-section">
      <div class="detail-header">
        <div class="detail-title">
          {{ t('history.finalText') }}
          <span v-if="record.editedText !== null" class="tag detail-tag">
            {{ t('postEdit.editedTag') }}
          </span>
          <!-- Describes the LLM step, so it sits on whichever section shows its output. -->
          <span v-else-if="showNoCorrectionTag(record)" class="tag detail-tag no-correction-tag">
            {{ t('history.noCorrection') }}
          </span>
          <span v-if="isFailedRecord(record)" class="tag detail-tag failed-tag">
            {{ t('history.transcriptionFailed') }}
          </span>
        </div>
        <NButton quaternary size="tiny" :disabled="!hasRecordText(record)" @click="copyText(finalText(record))">
          {{ t('common.copy') }}
        </NButton>
      </div>
      <div class="detail-body" :class="{ failed: isFailedRecord(record) }">
        {{ displayText(record) }}
      </div>
    </div>

    <div v-if="record.hasEditConflict && alternatives.length" class="detail-section conflict-section">
      <div class="detail-header">
        <div class="detail-title">{{ t('history.editConflictSection') }}</div>
        <NButton
          quaternary
          size="tiny"
          :loading="resolving"
          @click="resolveEditConflict(finalText(record))"
        >
          {{ t('history.editConflictKeepCurrent') }}
        </NButton>
      </div>
      <div v-for="alt in alternatives" :key="alt.editId" class="conflict-card">
        <div class="detail-body muted">
          {{ alt.finalText ?? t('history.editConflictRestoredOriginal') }}
        </div>
        <div class="conflict-card-footer">
          <span class="conflict-meta">{{ formatDateTime(alt.editedAt) }}</span>
          <NButton
            size="tiny"
            type="primary"
            secondary
            :loading="resolving"
            @click="resolveEditConflict(alt.finalText)"
          >
            {{ t('history.editConflictUseVersion') }}
          </NButton>
        </div>
      </div>
    </div>

    <div v-if="record.editedText !== null" class="detail-section">
      <div class="detail-header">
        <div class="detail-title">
          {{ t('postEdit.beforeEdit') }}
          <span v-if="showNoCorrectionTag(record)" class="tag detail-tag no-correction-tag">
            {{ t('history.noCorrection') }}
          </span>
        </div>
        <NButton quaternary size="tiny" @click="copyText(record.text)">
          {{ t('common.copy') }}
        </NButton>
      </div>
      <div class="detail-body muted">{{ record.text }}</div>
    </div>

    <div v-if="isFailedRecord(record)" class="detail-section">
      <div class="detail-header">
        <div class="detail-title">{{ t('history.failureReason') }}</div>
      </div>
      <div class="detail-body failed-detail">
        {{ failureMessage(record) }}
      </div>
    </div>

    <div class="detail-section">
      <div class="detail-header">
        <div class="detail-title">{{ originalHeading(record) }}</div>
        <NButton
          quaternary
          size="tiny"
          :disabled="!original"
          @click="original && copyText(original)"
        >
          {{ t('common.copy') }}
        </NButton>
      </div>
      <div class="detail-body muted" v-if="original">
        {{ original }}
      </div>
      <div class="detail-body muted" v-else>
        {{ t('history.noOriginalText') }}
      </div>
    </div>
  </div>
</template>

<style scoped>
.detail-panel {
  display: flex;
  flex-direction: column;
  gap: var(--spacing-lg);
}

.detail-summary {
  display: flex;
  flex-direction: column;
  gap: 10px;
  padding: 10px 12px;
  border-radius: var(--radius-md);
  background: var(--color-bg-tertiary);
}

.detail-summary-row {
  display: flex;
  flex-wrap: wrap;
  gap: 8px 16px;
  align-items: center;
}

.detail-summary-models {
  padding-top: 8px;
  border-top: 1px solid var(--color-divider);
}

.detail-item {
  display: inline-flex;
  align-items: center;
  gap: 6px;
  min-width: 0;
  max-width: 100%;
  color: var(--color-text-tertiary);
  font-size: var(--font-xs);
  line-height: 1.3;
}

.detail-item-model {
  min-width: min(320px, 100%);
}

.detail-item svg {
  flex: 0 0 auto;
  opacity: 0.6;
}

.detail-text {
  word-break: break-word;
  color: var(--color-text-tertiary);
}

.detail-section {
  display: flex;
  flex-direction: column;
  gap: var(--spacing-sm);
}

.detail-header {
  display: flex;
  justify-content: space-between;
  align-items: center;
}

.detail-title {
  display: inline-flex;
  align-items: center;
  gap: var(--spacing-sm);
  font-weight: 600;
}

.no-correction-tag {
  background: color-mix(in srgb, var(--color-success) 14%, transparent);
  color: var(--color-success);
}

.detail-body {
  border-radius: var(--radius-md);
  padding: var(--spacing-md);
  background: var(--color-bg-tertiary);
  white-space: pre-wrap;
  min-height: 120px;
  font-size: var(--font-md);
}

.detail-body.failed {
  color: var(--color-text-secondary);
}

.failed-detail {
  color: var(--color-error);
}

.conflict-card {
  display: flex;
  flex-direction: column;
  gap: 8px;
  padding: 10px 12px;
  border-radius: var(--radius-md);
  border: 1px solid color-mix(in srgb, var(--color-accent) 35%, var(--color-border));
  background: var(--color-bg-secondary);
}

.conflict-card-footer {
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: 8px;
}

.conflict-meta {
  font-size: var(--font-xs);
  color: var(--color-text-tertiary);
}

@media (max-width: 640px) {
  .detail-summary {
    padding: 10px;
  }

  .detail-summary-row {
    gap: 8px 10px;
  }

  .detail-item-model {
    min-width: 0;
  }
}
</style>
