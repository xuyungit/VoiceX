<script setup lang="ts">
import { computed } from 'vue'
import { useI18n } from 'vue-i18n'
import { useHistoryStore, type UsageStats } from '../stores/history'
import { useOverviewFormat } from '../utils/overviewFormat'
import AppIcon from './AppIcon.vue'

const emit = defineEmits<{ insights: [] }>()
const historyStore = useHistoryStore()
const { t } = useI18n()
const { formatDuration, formatShortDuration, formatCharacters, formatCount } = useOverviewFormat()

function stat(label: string, format: (stats: UsageStats) => string) {
  return { label, total: format(historyStore.stats), local: format(historyStore.localStats) }
}

function formatSpeed(stats: UsageStats) {
  // Keep the existing whole-minute denominator for both device scopes.
  const minutes = Math.floor(stats.totalDurationMs / 60000)
  const speed = minutes > 0 ? Math.round(stats.totalCharacters / minutes) : 0
  return t('overview.charactersPerMinute', { value: formatCount(speed || 0) })
}

function formatAverageLength(stats: UsageStats) {
  return stats.totalRecordingCount
    ? formatShortDuration(stats.totalDurationMs / stats.totalRecordingCount)
    : '—'
}

// Keep seconds visible for short reads.
function formatReadingDuration({ tts }: UsageStats) {
  const ms = tts.durationMs || 0
  return ms >= 3600000 ? formatDuration(ms) : formatShortDuration(ms)
}

const statSections = computed(() => [
  {
    title: t('overview.dictationSection'),
    rows: {
      headline: [
        stat(t('overview.totalCharacters'), s => formatCharacters(s.totalCharacters || 0)),
        stat(t('overview.totalDictationTime'), s => formatDuration(s.totalDurationMs || 0)),
      ],
      details: [
        stat(t('overview.averageDictationSpeed'), formatSpeed),
        stat(t('overview.averageRecordingLength'), formatAverageLength),
        stat(t('overview.recordingCount'), s => formatCount(s.totalRecordingCount || 0)),
        stat(t('overview.aiCalls'), s => formatCount(s.llmCorrectionCount || 0)),
      ],
    },
  },
  {
    title: t('overview.readingSection'),
    rows: {
      headline: [
        stat(t('overview.readCharacters'), s => formatCharacters(s.tts.characters || 0)),
        stat(t('overview.readDuration'), formatReadingDuration),
      ],
      details: [
        stat(t('overview.plainReadCount'), s => formatCount(s.tts.readCount || 0)),
        stat(t('overview.translateReadCount'), s => formatCount(s.tts.translateCount || 0)),
        stat(t('overview.summaryReadCount'), s => formatCount(s.tts.summaryCount || 0)),
        stat(t('overview.readAiCalls'), s => formatCount(s.tts.llmCount || 0)),
      ],
    },
  },
])

// "103 小时 5 分钟" -> numbers at full size, units smaller.
function valueParts(value: string) {
  return value
    .split(/(\d[\d.,]*)/)
    .filter(part => part !== '')
    .map(part => ({ text: part, unit: !/^\d/.test(part) }))
}

// In the narrow detail columns "This device 194 chars/min" wraps; the unit is
// already on the line above, so drop it when both values share it.
function localWithoutSharedUnit(local: string, total: string) {
  const unit = (value: string) => value.match(/[^\d.,]+$/)?.[0] ?? ''
  const suffix = unit(total)
  if (!suffix || unit(local) !== suffix) return local
  const value = local.slice(0, -suffix.length)
  return /^[\d.,]+$/.test(value) ? value : local
}

function weeklyShare(count: number) {
  const total = historyStore.weeklyTotalCount
  return total > 0 ? Math.round((count / total) * 100) : 0
}
</script>

<template>
  <section v-for="section in statSections" :key="section.title" class="stat-section">
    <h2 class="section-title">{{ section.title }}</h2>
    <div class="surface-card stat-panel">
      <div
        v-for="(stats, kind) in section.rows"
        :key="kind"
        class="stat-row"
        :class="kind"
        :style="{ '--columns': stats.length }"
      >
        <div v-for="stat in stats" :key="stat.label" class="stat">
          <div class="stat-label">{{ stat.label }}</div>
          <div class="stat-value">
            <span v-for="(part, i) in valueParts(stat.total)" :key="i" :class="{ unit: part.unit }">{{ part.text }}</span>
          </div>
          <div v-if="stat.local !== stat.total" class="stat-local">
            {{ t('overview.thisDevice') }} {{ kind === 'details' ? localWithoutSharedUnit(stat.local, stat.total) : stat.local }}
          </div>
        </div>
      </div>
    </div>
  </section>

  <section v-if="historyStore.weeklyTopApps.length > 0" class="surface-card teaser-card">
    <div class="teaser-left">
      <span class="teaser-label">{{ t('overview.weeklyTopApps') }}</span>
      <div class="teaser-pills">
        <span v-for="app in historyStore.weeklyTopApps" :key="`${app.platform}:${app.appKey}`" class="teaser-pill">
          <AppIcon :platform="app.platform" :app-key="app.appKey" :app-name="app.appName" size="xs" />
          <span class="teaser-name">{{ app.appName }}</span>
          <span class="teaser-pct">{{ weeklyShare(app.usageCount) }}%</span>
        </span>
      </div>
    </div>
    <button type="button" class="teaser-link" @click="emit('insights')">
      {{ t('overview.viewActivityAndApps') }} →
    </button>
  </section>
</template>

<style scoped>
.stat-section {
  display: flex;
  flex-direction: column;
  gap: 6px;
  container-type: inline-size;
}

.section-title {
  padding: 0 2px;
}

.stat-panel {
  padding: 0;
}

.stat-row {
  display: grid;
  grid-template-columns: repeat(var(--columns), minmax(0, 1fr));
  gap: 16px;
  padding: 12px 18px;
}

.stat-row.details {
  border-top: 1px solid var(--color-divider);
}

.stat {
  display: flex;
  flex-direction: column;
  gap: 2px;
  min-width: 0;
}

.stat-label {
  font-size: var(--font-sm);
  color: var(--color-text-secondary);
}

.stat-value {
  font-weight: 600;
  font-variant-numeric: tabular-nums;
  letter-spacing: -0.01em;
  white-space: nowrap;
  overflow: hidden;
  text-overflow: ellipsis;
}

.headline .stat-value {
  margin-top: 2px;
  font-size: 24px;
  line-height: 1.2;
}

.details .stat-value {
  font-size: 17px;
  line-height: 1.3;
}

.stat-value .unit {
  font-weight: 500;
  color: var(--color-text-secondary);
  letter-spacing: 0;
}

.headline .stat-value .unit {
  font-size: var(--font-md);
}

.details .stat-value .unit {
  font-size: var(--font-sm);
}

.stat-local {
  font-size: var(--font-sm);
  color: var(--color-text-tertiary);
  font-variant-numeric: tabular-nums;
}

.teaser-card {
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: 12px;
  flex-wrap: wrap;
  padding: 10px 16px;
}

.teaser-left {
  display: flex;
  align-items: center;
  gap: 10px;
  flex-wrap: wrap;
  min-width: 0;
}

.teaser-label {
  font-size: var(--font-sm);
  color: var(--color-text-secondary);
}

.teaser-pills {
  display: flex;
  align-items: center;
  gap: 6px;
  flex-wrap: wrap;
}

.teaser-pill {
  display: inline-flex;
  align-items: center;
  gap: 5px;
  padding: 2px 8px;
  border-radius: 6px;
  background: var(--color-bg-tertiary);
  font-size: var(--font-xs);
}

.teaser-name {
  color: var(--color-text-primary);
  font-weight: 500;
}

.teaser-pct {
  color: var(--color-text-tertiary);
  font-variant-numeric: tabular-nums;
}

.teaser-link {
  font-size: var(--font-xs);
  font-weight: 500;
  color: var(--color-accent);
  white-space: nowrap;
}

.teaser-link:hover {
  color: var(--color-accent-hover);
}

/* Narrow windows: detail stats wrap to two columns. */
@container (max-width: 520px) {
  .stat-row.details {
    grid-template-columns: repeat(2, minmax(0, 1fr));
  }
}
</style>
