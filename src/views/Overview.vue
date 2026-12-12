<script setup lang="ts">
import { onMounted, computed, ref, watch } from 'vue'
import { useI18n } from 'vue-i18n'
import { NEmpty } from 'naive-ui'
import { useHistoryStore, type AppUsageRange, type AppUsageStat, type ModelUsageItem } from '../stores/history'
import { useSettingsStore } from '../stores/settings'
import { useSyncStore } from '../stores/sync'
import { formatDictationHotkey } from '../utils/hotkey'
import { asrProviderLabel } from '../utils/providerOptions'
import { llmProviderLabel } from '../utils/llmOptions'
import {
  buildActivityGrid,
  type ActivityCell,
  type ActivityMetric,
  type ActivityMode,
} from '../utils/activityGrid'
import { useOverviewFormat } from '../utils/overviewFormat'
import OverviewCore from '../components/OverviewCore.vue'
import PermissionSetupCard from '../components/PermissionSetupCard.vue'
import AppIcon from '../components/AppIcon.vue'
import SegmentedControl from '../components/SegmentedControl.vue'

type OverviewTab = 'core' | 'insights'
type AppSortBy = 'count' | 'chars' | 'duration'
type ModelKindTab = 'asr' | 'llm'

const historyStore = useHistoryStore()
const settingsStore = useSettingsStore()
const syncStore = useSyncStore()
const { t, locale } = useI18n()

const activeTab = ref<OverviewTab>('core')
const activityMetric = ref<ActivityMetric>('chars')
const activityMode = ref<ActivityMode>('daily')
const appSortBy = ref<AppSortBy>('count')
const modelKindTab = ref<ModelKindTab>('asr')

const hoveredCell = ref<ActivityCell | null>(null)
const tooltipStyle = ref<{ left: string; top: string }>({ left: '0px', top: '0px' })
const gridPanelRef = ref<HTMLElement | null>(null)

const hotkeyDisplay = computed(() => formatDictationHotkey(settingsStore.settings.hotkeyConfig))

const asrDisplay = computed(() => asrProviderLabel(settingsStore.settings.asrProviderType, t, 'short'))
const llmDisplay = computed(() => settingsStore.settings.enableLlmCorrection
  ? llmProviderLabel(settingsStore.settings, t, 'short')
  : t('overview.off')
)

const syncActive = computed(() => {
  const v2 = syncStore.v2Status
  if (v2.configured && v2.status !== 'disabled') return true
  return settingsStore.settings.syncEnabled
})

const syncDisplay = computed(() => {
  return syncActive.value ? t('overview.on') : t('overview.off')
})

const { formatDuration, formatShortDuration, formatCharacters, formatCount } = useOverviewFormat()

const formatCompactAppDuration = (durationMs: number) => {
  if (durationMs >= 60000) return formatDuration(durationMs)
  return formatShortDuration(durationMs)
}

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

function formatShortDate(isoDate: string): string {
  const [y, m, d] = isoDate.split('-').map(Number)
  return new Intl.DateTimeFormat(locale.value, { month: 'short', day: 'numeric' }).format(
    new Date(y, (m || 1) - 1, d || 1),
  )
}

function formatFullDate(isoDate: string): string {
  const [y, m, d] = isoDate.split('-').map(Number)
  return new Intl.DateTimeFormat(locale.value, { year: 'numeric', month: 'short', day: 'numeric' }).format(
    new Date(y, (m || 1) - 1, d || 1),
  )
}

const tooltipText = computed(() => {
  const cell = hoveredCell.value
  if (!cell) return ''
  if (activityMode.value === 'daily') {
    return t('overview.tooltipDay', {
      date: formatShortDate(cell.localDate),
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
    ? t('overview.tooltipWeek', { date: formatFullDate(cell.weekStartDate), value })
    : t('overview.tooltipCumulative', { date: formatFullDate(cell.weekStartDate), value })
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

function metricValue(item: AppUsageStat, sortBy: AppSortBy): number {
  if (sortBy === 'chars') return item.totalCharacters
  if (sortBy === 'duration') return item.totalDurationMs
  return item.usageCount
}

const sortedApps = computed(() => {
  const items = [...historyStore.appStats]
  items.sort((a, b) => metricValue(b, appSortBy.value) - metricValue(a, appSortBy.value))
  return items
})

const periodTotals = computed(() => {
  const items = sortedApps.value
  const totalCount = items.reduce((sum, item) => sum + item.usageCount, 0)
  const totalChars = items.reduce((sum, item) => sum + item.totalCharacters, 0)
  const totalDurationMs = items.reduce((sum, item) => sum + item.totalDurationMs, 0)
  const totalMetric = items.reduce((sum, item) => sum + metricValue(item, appSortBy.value), 0)
  const maxMetric = items.reduce((max, item) => Math.max(max, metricValue(item, appSortBy.value)), 0)
  const topApp = items[0] ?? null
  const topShare =
    topApp && totalMetric > 0 ? Math.round((metricValue(topApp, appSortBy.value) / totalMetric) * 100) : 0
  return { totalCount, totalChars, totalDurationMs, totalMetric, maxMetric, topApp, topShare }
})

function appSharePct(item: AppUsageStat): number {
  const total = periodTotals.value.totalMetric
  if (total <= 0) return 0
  return Math.round((metricValue(item, appSortBy.value) / total) * 100)
}

function appBarWidthPct(item: AppUsageStat): number {
  const max = periodTotals.value.maxMetric
  if (max <= 0) return 0
  return Math.max(4, Math.round((metricValue(item, appSortBy.value) / max) * 100))
}

function primaryAppMetric(item: AppUsageStat): string {
  if (appSortBy.value === 'chars') {
    return t('overview.charsUnit', { count: formatCharacters(item.totalCharacters) })
  }
  if (appSortBy.value === 'duration') {
    return formatCompactAppDuration(item.totalDurationMs)
  }
  return t('overview.countUnit', { count: formatCount(item.usageCount) })
}

function secondaryAppMetric(item: AppUsageStat): string {
  const avg = t('overview.avgCharsPerUse', {
    count: formatCount(Math.round(item.totalCharacters / Math.max(1, item.usageCount))),
  })
  if (appSortBy.value === 'chars') {
    return `${t('overview.countUnit', { count: formatCount(item.usageCount) })} · ${formatCompactAppDuration(item.totalDurationMs)} · ${avg}`
  }
  if (appSortBy.value === 'duration') {
    return `${t('overview.countUnit', { count: formatCount(item.usageCount) })} · ${t('overview.charsUnit', { count: formatCharacters(item.totalCharacters) })} · ${avg}`
  }
  return `${t('overview.charsUnit', { count: formatCharacters(item.totalCharacters) })} · ${formatCompactAppDuration(item.totalDurationMs)} · ${avg}`
}

function showAppSubKey(item: AppUsageStat): boolean {
  return item.appKey.trim().toLowerCase() !== item.appName.trim().toLowerCase()
}

function formatPlatformLabel(platform: string): string {
  const lower = platform.trim().toLowerCase()
  if (lower === 'macos') return 'macOS'
  if (lower === 'windows') return 'Windows'
  return platform
}

const activeModelItems = computed<ModelUsageItem[]>(() =>
  modelKindTab.value === 'asr'
    ? historyStore.modelStats.asrModels
    : historyStore.modelStats.llmModels,
)

const activeModelTotals = computed(() => {
  const items = activeModelItems.value
  const totalCount = items.reduce((sum, item) => sum + item.usageCount, 0)
  const maxCount = items.reduce((max, item) => Math.max(max, item.usageCount), 0)
  return { totalCount, maxCount }
})

function modelSharePct(item: ModelUsageItem): number {
  const total = activeModelTotals.value.totalCount
  if (total <= 0) return 0
  return Math.round((item.usageCount / total) * 100)
}

function modelBarWidthPct(item: ModelUsageItem): number {
  const max = activeModelTotals.value.maxCount
  if (max <= 0) return 0
  return Math.max(4, Math.round((item.usageCount / max) * 100))
}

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

watch(
  [() => historyStore.statsRevision, () => historyStore.appUsageRange, activeTab],
  () => historyStore.loadOverviewPanels(activeTab.value === 'insights'),
)

onMounted(() => historyStore.loadStats())
</script>

<template>
  <div class="page overview-page">
    <div class="page-header">
      <div class="header-top">
        <h1 class="page-title">{{ t('overview.title') }}</h1>
        <div class="header-controls">
          <SegmentedControl
            class="compact"
            :label="t('overview.scope')"
            :model-value="historyStore.overviewScope"
            :options="[
              { value: 'all', label: t('overview.scopeAllDevices') },
              { value: 'local', label: t('overview.scopeLocalOnly') }
            ]"
            @update:model-value="historyStore.setOverviewScope"
          />
          <SegmentedControl
            v-model="activeTab"
            panel-id="overview-content"
            :label="t('overview.title')"
            :options="[
              { value: 'core', label: t('overview.tabCore') },
              { value: 'insights', label: t('overview.tabActivityAndApps') }
            ]"
          />
        </div>
      </div>

      <div class="status-bar">
        <div class="info-pill">
          <span class="info-pill-label">{{ t('overview.hotkey') }}</span>
          <span class="info-pill-value">{{ hotkeyDisplay }}</span>
        </div>
        <div class="info-pill">
          <span class="info-pill-label">{{ t('overview.asrProvider') }}</span>
          <span class="info-pill-value">{{ asrDisplay }}</span>
        </div>
        <div class="info-pill">
          <span class="info-pill-label">{{ t('overview.llmCorrection') }}</span>
          <span class="info-pill-value llm-name" :title="llmDisplay" :class="{ off: !settingsStore.settings.enableLlmCorrection }">{{ llmDisplay }}</span>
        </div>
        <div class="info-pill">
          <span class="info-pill-label">{{ t('overview.syncStatus') }}</span>
          <span class="info-pill-value" :class="{ off: !syncActive }">{{ syncDisplay }}</span>
        </div>
      </div>
    </div>

    <PermissionSetupCard />

    <div v-if="activeTab === 'core'" id="overview-content" role="tabpanel" aria-labelledby="overview-content-core" tabindex="0">
      <OverviewCore @insights="activeTab = 'insights'" />
    </div>

    <div v-else id="overview-content" role="tabpanel" aria-labelledby="overview-content-insights" tabindex="0">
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
                type="button"
                class="mode-link"
                :class="{ active: activityMode === 'daily' }"
                @click="activityMode = 'daily'"
              >
                {{ t('overview.modeDaily') }}
              </button>
              <button
                type="button"
                class="mode-link"
                :class="{ active: activityMode === 'weekly' }"
                @click="activityMode = 'weekly'"
              >
                {{ t('overview.modeWeekly') }}
              </button>
              <button
                type="button"
                class="mode-link"
                :class="{ active: activityMode === 'cumulative' }"
                @click="activityMode = 'cumulative'"
              >
                {{ t('overview.modeCumulative') }}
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
          <div v-if="sortedApps.length === 0" class="app-empty">
            <NEmpty :description="t('overview.emptyApps')" />
          </div>
          <template v-else>
            <div class="app-summary-strip">
              <div class="summary-cell">
                <div class="summary-label">{{ t('overview.activeApps') }}</div>
                <div class="summary-value">{{ t('overview.appsCountUnit', { count: formatCount(sortedApps.length) }) }}</div>
              </div>
              <div class="summary-cell">
                <div class="summary-label">{{ t('overview.mostUsedApp') }}</div>
                <div class="summary-value summary-top-app truncate">
                  <AppIcon
                    v-if="periodTotals.topApp"
                    :platform="periodTotals.topApp.platform"
                    :app-key="periodTotals.topApp.appKey"
                    :app-name="periodTotals.topApp.appName"
                    size="sm"
                  />
                  <span class="truncate">{{ periodTotals.topApp?.appName ?? '—' }}</span>
                  <span v-if="periodTotals.topApp" class="summary-sub">{{ periodTotals.topShare }}%</span>
                </div>
              </div>
              <div class="summary-cell">
                <div class="summary-label">{{ t('overview.periodTotal') }}</div>
                <div class="summary-value">
                  {{ t('overview.countUnit', { count: formatCount(periodTotals.totalCount) }) }}
                  · {{ t('overview.charsUnit', { count: formatCharacters(periodTotals.totalChars) }) }}
                  · {{ formatCompactAppDuration(periodTotals.totalDurationMs) }}
                </div>
              </div>
            </div>

            <div class="app-list">
              <div v-for="(item, index) in sortedApps" :key="`${item.platform}:${item.appKey}`" class="app-row">
                <div class="app-main">
                  <AppIcon :platform="item.platform" :app-key="item.appKey" :app-name="item.appName" size="md" />
                  <div class="app-info">
                    <div class="app-title-line">
                      <span class="app-rank">{{ index + 1 }}.</span>
                      <span class="app-name">{{ item.appName }}</span>
                      <span
                        v-if="historyStore.overviewScope === 'all' && item.platform"
                        class="platform-tag"
                      >
                        {{ formatPlatformLabel(item.platform) }}
                      </span>
                      <span v-if="showAppSubKey(item)" class="app-key">{{ item.appKey }}</span>
                    </div>
                    <div class="app-bar-track">
                      <div class="app-bar-fill" :style="{ width: `${appBarWidthPct(item)}%` }" />
                    </div>
                  </div>
                </div>
                <div class="app-metrics">
                  <div class="app-metric-primary">
                    {{ primaryAppMetric(item) }}
                    <span class="app-share">({{ appSharePct(item) }}%)</span>
                  </div>
                  <div class="app-metric-secondary">
                    {{ secondaryAppMetric(item) }}
                  </div>
                </div>
              </div>
            </div>
          </template>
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
          <div v-else class="app-list">
            <div v-for="(item, index) in activeModelItems" :key="item.modelName" class="app-row">
              <div class="app-main">
                <div class="app-info">
                  <div class="app-title-line">
                    <span class="app-rank">{{ index + 1 }}.</span>
                    <span class="app-name">{{ item.modelName }}</span>
                  </div>
                  <div class="app-bar-track">
                    <div class="app-bar-fill" :style="{ width: `${modelBarWidthPct(item)}%` }" />
                  </div>
                </div>
              </div>
              <div class="app-metrics">
                <div class="app-metric-primary">
                  {{ t('overview.countUnit', { count: formatCount(item.usageCount) }) }}
                  <span class="app-share">({{ modelSharePct(item) }}%)</span>
                </div>
                <div class="app-metric-secondary">
                  {{ t('overview.charsUnit', { count: formatCharacters(item.totalCharacters) }) }}
                  · {{ formatCompactAppDuration(item.totalDurationMs) }}
                </div>
              </div>
            </div>
          </div>
          <div v-if="modelFootnoteParts.length > 0" class="model-footnote">
            {{ modelFootnoteParts.join(' · ') }}
          </div>
        </div>
      </section>
    </div>
  </div>
</template>

<style scoped>
/* Core tab stays sized so every stat fits the default 900 x 650 window without scrolling. */
.overview-page {
  max-width: 760px;
  gap: 20px;
  padding-bottom: var(--spacing-xl);
}

.page-header {
  gap: 12px;
}

.header-top {
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: 12px;
  flex-wrap: wrap;
}

[role="tabpanel"] {
  display: flex;
  flex-direction: column;
  gap: inherit;
}

.status-bar {
  display: flex;
  flex-wrap: wrap;
  gap: 8px;
}

.llm-name {
  max-width: 22ch;
  overflow: hidden;
  text-overflow: ellipsis;
}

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

.app-summary-strip {
  display: grid;
  grid-template-columns: repeat(3, minmax(0, 1fr));
  gap: 14px;
  padding: 10px 16px;
  background: var(--color-bg-tertiary);
  border-bottom: 1px solid var(--color-divider);
}

.summary-cell {
  min-width: 0;
}

.summary-label {
  font-size: var(--font-xs);
  color: var(--color-text-tertiary);
}

.summary-value {
  margin-top: 2px;
  font-size: var(--font-md);
  font-weight: 600;
  font-variant-numeric: tabular-nums;
  color: var(--color-text-primary);
}

.summary-top-app {
  display: flex;
  align-items: center;
  gap: 6px;
}

.summary-sub {
  margin-left: 2px;
  flex-shrink: 0;
  font-size: var(--font-xs);
  font-weight: 400;
  color: var(--color-text-secondary);
}

.app-list {
  display: flex;
  flex-direction: column;
}

.app-row {
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: 16px;
  padding: 11px 16px;
  border-top: 1px solid var(--color-divider);
}

.app-row:first-child {
  border-top: none;
}

.app-main {
  display: flex;
  align-items: center;
  gap: 12px;
  flex: 1;
  min-width: 0;
}

.app-info {
  flex: 1;
  min-width: 0;
  display: flex;
  flex-direction: column;
  gap: 6px;
}

.app-title-line {
  display: flex;
  align-items: baseline;
  gap: 6px;
  min-width: 0;
}

.app-rank {
  font-size: var(--font-xs);
  color: var(--color-text-tertiary);
  font-variant-numeric: tabular-nums;
}

.app-name {
  font-size: var(--font-md);
  font-weight: 600;
  color: var(--color-text-primary);
  white-space: nowrap;
  overflow: hidden;
  text-overflow: ellipsis;
}

.app-key {
  font-size: var(--font-xs);
  color: var(--color-text-tertiary);
  white-space: nowrap;
  overflow: hidden;
  text-overflow: ellipsis;
}

.app-bar-track {
  height: 5px;
  width: 100%;
  border-radius: 999px;
  background: var(--color-bg-tertiary);
  overflow: hidden;
}

.app-bar-fill {
  height: 100%;
  border-radius: 999px;
  background: var(--color-accent);
  transition: width 0.25s ease;
}

.app-metrics {
  flex-shrink: 0;
  text-align: right;
  font-variant-numeric: tabular-nums;
}

.app-metric-primary {
  font-size: var(--font-md);
  font-weight: 600;
  color: var(--color-text-primary);
}

.app-share {
  font-size: var(--font-xs);
  font-weight: 400;
  color: var(--color-text-secondary);
}

.app-metric-secondary {
  margin-top: 2px;
  font-size: var(--font-xs);
  color: var(--color-text-tertiary);
}

.header-controls {
  display: flex;
  align-items: center;
  gap: 8px;
  flex-wrap: wrap;
}

.platform-tag {
  flex-shrink: 0;
  padding: 1px 6px;
  border-radius: 999px;
  font-size: 10px;
  font-weight: 500;
  color: var(--color-text-secondary);
  background: var(--color-bg-tertiary);
}

.model-footnote {
  padding-top: 10px;
  margin-top: 6px;
  border-top: 1px solid var(--color-border);
  font-size: var(--font-xs);
  color: var(--color-text-tertiary);
}
</style>
