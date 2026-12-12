<script setup lang="ts">
import { computed, ref } from 'vue'
import { useI18n } from 'vue-i18n'
import { NEmpty } from 'naive-ui'
import { useHistoryStore, type AppUsageRange } from '../stores/history'
import {
  buildActivityGrid,
  type ActivityCell,
  type ActivityMetric,
  type ActivityMode,
} from '../utils/activityGrid'
import { useOverviewFormat } from '../utils/overviewFormat'
import type { AppSortBy, ModelKindTab } from '../utils/overviewUsage'
import OverviewUsageList from './OverviewUsageList.vue'
import SegmentedControl from './SegmentedControl.vue'

const historyStore = useHistoryStore()
const { t, locale } = useI18n()
const activityMetric = defineModel<ActivityMetric>('activityMetric', { required: true })
const activityMode = defineModel<ActivityMode>('activityMode', { required: true })
const appSortBy = defineModel<AppSortBy>('appSortBy', { required: true })
const modelKindTab = defineModel<ModelKindTab>('modelKindTab', { required: true })

const hoveredCell = ref<ActivityCell | null>(null)
const tooltipStyle = ref<{ left: string; top: string }>({ left: '0px', top: '0px' })
const gridPanelRef = ref<HTMLElement | null>(null)

const { formatCharacters, formatCount } = useOverviewFormat()

const activityGrid = computed(() => {
  const data = historyStore.dailyActivity
  if (!data) return null
  return buildActivityGrid(data, activityMetric.value, activityMode.value, locale.value)
})

const undatedActivityNote = computed(() => {
  const data = historyStore.dailyActivity
  if (!data) return ''
  const count = activityMetric.value === 'chars' ? data.undatedCharacters : data.undatedCount
  if (count <= 0) return ''
  const value = activityMetric.value === 'chars'
    ? t('overview.charsUnit', { count: formatCharacters(count) })
    : t('overview.countUnit', { count: formatCount(count) })
  return t('overview.undatedActivity', { value })
})

const activityModes = computed(() => [
  { value: 'daily', label: t('overview.modeDaily') },
  { value: 'weekly', label: t('overview.modeWeekly') },
  { value: 'cumulative', label: t('overview.modeCumulative') },
] as const)

function formatActivityDate(isoDate: string, withYear = false): string {
  const [y, m, d] = isoDate.split('-').map(Number)
  return new Intl.DateTimeFormat(locale.value, {
    year: withYear ? 'numeric' : undefined, month: 'short', day: 'numeric',
  }).format(new Date(y, (m || 1) - 1, d || 1))
}

const tooltipText = computed(() => {
  const cell = hoveredCell.value
  if (!cell) return ''
  if (activityMode.value === 'daily') {
    return t('overview.tooltipDay', {
      date: formatActivityDate(cell.localDate),
      chars: formatCharacters(cell.chars),
      count: formatCount(cell.count),
    })
  }
  const value =
    activityMetric.value === 'chars'
      ? t('overview.charsUnit', {
          count: formatCharacters(
            activityMode.value === 'weekly' ? cell.weeklyChars : cell.cumulativeChars,
          ),
        })
      : t('overview.countUnit', {
          count: formatCount(
            activityMode.value === 'weekly' ? cell.weeklyCount : cell.cumulativeCount,
          ),
        })
  return activityMode.value === 'weekly'
    ? t('overview.tooltipWeek', { date: formatActivityDate(cell.weekStartDate, true), value })
    : t('overview.tooltipCumulative', { date: formatActivityDate(cell.weekStartDate, true), value })
})

function onCellEnter(event: MouseEvent, cell: ActivityCell) {
  if (cell.isFuture) {
    hoveredCell.value = null
    return
  }
  hoveredCell.value = cell
  const target = event.currentTarget as HTMLElement | null
  const panel = gridPanelRef.value
  if (!target || !panel) return
  const cellRect = target.getBoundingClientRect()
  const panelRect = panel.getBoundingClientRect()
  const left = Math.min(Math.max(10, cellRect.left - panelRect.left - 44), Math.max(10, panelRect.width - 210))
  const top = Math.max(6, cellRect.top - panelRect.top - 36)
  tooltipStyle.value = { left: `${left}px`, top: `${top}px` }
}

function onCellLeave() {
  hoveredCell.value = null
}

const timeRanges = computed<Array<{ value: AppUsageRange; label: string }>>(() => [
  { value: 'today', label: t('overview.rangeToday') },
  { value: 'week', label: t('overview.rangeWeek') },
  { value: 'month', label: t('overview.rangeMonth') },
  { value: 'all', label: t('overview.rangeAll') },
])

const sortOptions = computed<Array<{ value: AppSortBy; label: string }>>(() => [
  { value: 'count', label: t('overview.sortByCount') },
  { value: 'chars', label: t('overview.sortByChars') },
  { value: 'duration', label: t('overview.sortByDuration') },
])

const activeModelItems = computed(() =>
  modelKindTab.value === 'asr'
    ? historyStore.modelStats.asrModels
    : historyStore.modelStats.llmModels,
)

const modelFootnoteParts = computed<string[]>(() => {
  const m = historyStore.modelStats
  const parts: string[] = []
  if (modelKindTab.value === 'asr') {
    if (m.unattributedAsrCount > 0) {
      parts.push(t('overview.modelUnattributedAsr', { count: formatCount(m.unattributedAsrCount) }))
    }
  } else {
    if (m.unattributedLlmCount > 0) {
      parts.push(t('overview.modelUnattributedLlm', { count: formatCount(m.unattributedLlmCount) }))
    }
    if (m.noLlmCount > 0) {
      parts.push(t('overview.modelNoLlm', { count: formatCount(m.noLlmCount) }))
    }
  }
  if (m.undatedCount > 0) {
    parts.push(t('overview.modelUndated', { count: formatCount(m.undatedCount) }))
  }
  return parts
})
</script>

<template>
  <section class="insights-section">
    <div class="insights-header">
      <h2 class="section-title">{{ t('overview.activitySection') }}</h2>
      <div class="insights-controls">
        <SegmentedControl
          v-model="activityMetric"
          class="compact"
          :label="t('overview.activitySection')"
          :options="[
            { value: 'chars', label: t('overview.metricChars') },
            { value: 'count', label: t('overview.metricCount') }
          ]"
        />
        <div class="mode-links">
          <button
            v-for="mode in activityModes"
            :key="mode.value"
            type="button"
            class="mode-link"
            :class="{ active: activityMode === mode.value }"
            @click="activityMode = mode.value"
          >
            {{ mode.label }}
          </button>
        </div>
      </div>
    </div>

    <div ref="gridPanelRef" class="surface-card activity-panel">
      <div v-if="hoveredCell && tooltipText" class="activity-tooltip" :style="tooltipStyle">
        {{ tooltipText }}
      </div>

      <div v-if="activityGrid" class="dot-grid">
        <div v-for="(col, colIdx) in activityGrid.columns" :key="colIdx" class="dot-col">
          <div
            v-for="cell in col"
            :key="cell.localDate"
            class="dot-cell"
            :class="[`level-${cell.level}`, { future: cell.isFuture }]"
            @mouseenter="e => onCellEnter(e, cell)"
            @mouseleave="onCellLeave"
          />
        </div>
      </div>

      <div v-if="activityGrid" class="activity-footer">
        <div class="month-track">
          <span
            v-for="m in activityGrid.monthLabels"
            :key="`${m.colIndex}-${m.label}`"
            class="month-label"
            :style="{ gridColumnStart: m.colIndex + 1 }"
          >
            {{ m.label }}
          </span>
        </div>
        <div v-if="undatedActivityNote || activityMode === 'daily'" class="activity-meta-row">
          <span v-if="undatedActivityNote" class="activity-undated-note">{{ undatedActivityNote }}</span>
          <div v-if="activityMode === 'daily'" class="activity-legend">
            <span>{{ t('overview.legendLess') }}</span>
            <span class="legend-dot level-0" />
            <span class="legend-dot level-1" />
            <span class="legend-dot level-2" />
            <span class="legend-dot level-3" />
            <span class="legend-dot level-4" />
            <span>{{ t('overview.legendMore') }}</span>
          </div>
        </div>
      </div>
    </div>
  </section>

  <section class="insights-section">
    <div class="insights-header">
      <h2 class="section-title">{{ t('overview.appDistributionSection') }}</h2>
      <div class="insights-controls">
        <SegmentedControl
          class="compact"
          :label="t('overview.usagePeriod')"
          :model-value="historyStore.appUsageRange"
          :options="timeRanges"
          @update:model-value="historyStore.setAppUsageRange"
        />
        <SegmentedControl
          v-model="appSortBy"
          class="compact"
          :label="t('overview.usageSort')"
          :options="sortOptions"
        />
      </div>
    </div>

    <div class="surface-card app-panel">
      <div v-if="historyStore.appStats.length === 0" class="app-empty">
        <NEmpty :description="t('overview.emptyApps')" />
      </div>
      <OverviewUsageList
        v-else
        :items="historyStore.appStats"
        :sort-by="appSortBy"
        :show-platform="historyStore.overviewScope === 'all'"
      />
    </div>
  </section>

  <section class="insights-section">
    <div class="insights-header">
      <h2 class="section-title">{{ t('overview.modelUsageSection') }}</h2>
      <div class="insights-controls">
        <SegmentedControl
          v-model="modelKindTab"
          class="compact"
          :label="t('overview.modelUsageSection')"
          :options="[
            { value: 'asr', label: t('overview.modelKindAsr') },
            { value: 'llm', label: t('overview.modelKindLlm') }
          ]"
        />
      </div>
    </div>

    <div class="surface-card app-panel">
      <div v-if="activeModelItems.length === 0" class="app-empty">
        <NEmpty :description="t('overview.emptyModels')" />
      </div>
      <OverviewUsageList v-else :items="activeModelItems" />
      <div v-if="modelFootnoteParts.length > 0" class="model-footnote">
        {{ modelFootnoteParts.join(' · ') }}
      </div>
    </div>
  </section>
</template>

<style scoped>
.insights-section {
  display: flex;
  flex-direction: column;
  gap: 8px;
}

.insights-header {
  padding: 0 2px;
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: 12px;
  flex-wrap: wrap;
}

.insights-controls {
  display: flex;
  align-items: center;
  gap: 10px;
  flex-wrap: wrap;
}

.mode-links {
  display: inline-flex;
  align-items: center;
  gap: 10px;
}

.mode-link {
  font-size: var(--font-xs);
  color: var(--color-text-tertiary);
  transition: color var(--transition-fast);
}

.mode-link:hover {
  color: var(--color-text-primary);
}

.mode-link.active {
  color: var(--color-text-primary);
  font-weight: 600;
}

.activity-panel {
  position: relative;
  padding: 14px 16px 12px;
  display: flex;
  flex-direction: column;
  gap: 8px;
}

.activity-tooltip {
  position: absolute;
  z-index: 10;
  pointer-events: none;
  padding: 5px 10px;
  border-radius: 6px;
  background: var(--color-text-primary);
  color: var(--color-bg-primary);
  font-size: var(--font-xs);
  font-weight: 500;
  white-space: nowrap;
  box-shadow: var(--shadow-md);
}

.dot-grid {
  display: grid;
  grid-template-columns: repeat(52, minmax(0, 1fr));
  gap: 3px;
}

.dot-col {
  display: grid;
  grid-template-rows: repeat(7, minmax(0, 1fr));
  gap: 3px;
}

.dot-cell,
.legend-dot {
  border-radius: 2.5px;
}

.dot-cell {
  aspect-ratio: 1 / 1;
  transition: transform var(--transition-fast);
}

.dot-cell:not(.future):hover {
  transform: scale(1.25);
  outline: 1.5px solid var(--color-text-primary);
  outline-offset: 1px;
}

.dot-cell.future {
  opacity: 0;
  pointer-events: none;
}

.level-0 {
  background: color-mix(in srgb, var(--color-text-primary) 7%, transparent);
}

.level-1 {
  background: color-mix(in srgb, var(--color-accent) 26%, transparent);
}

.level-2 {
  background: color-mix(in srgb, var(--color-accent) 50%, transparent);
}

.level-3 {
  background: color-mix(in srgb, var(--color-accent) 75%, transparent);
}

.level-4 {
  background: var(--color-accent);
}

.activity-footer {
  display: flex;
  flex-direction: column;
  gap: 6px;
  font-size: var(--font-xs);
  color: var(--color-text-tertiary);
}

.month-track {
  display: grid;
  grid-template-columns: repeat(52, minmax(0, 1fr));
  gap: 3px;
  width: 100%;
  min-width: 0;
}

.month-label {
  grid-row: 1;
  white-space: nowrap;
  font-size: 11px;
}

.activity-meta-row {
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: 12px;
  flex-wrap: wrap;
}

.activity-undated-note {
  color: var(--color-text-tertiary);
}

.activity-legend {
  display: inline-flex;
  align-items: center;
  margin-left: auto;
  gap: 3px;
  font-size: 11px;
}

.legend-dot {
  width: 9px;
  height: 9px;
}

.app-panel {
  padding: 0;
  overflow: hidden;
}

.app-empty {
  padding: 32px 16px;
}

.model-footnote {
  padding-top: 10px;
  margin-top: 6px;
  border-top: 1px solid var(--color-border);
  font-size: var(--font-xs);
  color: var(--color-text-tertiary);
}
</style>
