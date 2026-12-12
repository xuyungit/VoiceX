<script setup lang="ts">
import { computed } from 'vue'
import { useI18n } from 'vue-i18n'
import type { AppUsageStat, ModelUsageItem } from '../stores/history'
import { useOverviewFormat } from '../utils/overviewFormat'
import { usageBreakdown, type AppSortBy } from '../utils/overviewUsage'
import AppIcon from './AppIcon.vue'

const props = defineProps<{
  items: (AppUsageStat | ModelUsageItem)[]
  sortBy?: AppSortBy
  showPlatform?: boolean
}>()
const { t } = useI18n()
const { formatDuration, formatShortDuration, formatCharacters, formatCount } = useOverviewFormat()

const formatCompactAppDuration = (durationMs: number) => {
  if (durationMs >= 60000) return formatDuration(durationMs)
  return formatShortDuration(durationMs)
}

function formatPlatformLabel(platform: string): string {
  const lower = platform.trim().toLowerCase()
  if (lower === 'macos') return 'macOS'
  if (lower === 'windows') return 'Windows'
  return platform
}

const usage = computed(() => usageBreakdown(props.items, props.sortBy))
const totals = computed(() => usage.value.totals)
const rows = computed(() => usage.value.rows.map(({ item, share, width }) => {
  const app = 'appName' in item ? item : null
  const labels = {
    count: t('overview.countUnit', { count: formatCount(item.usageCount) }),
    chars: t('overview.charsUnit', { count: formatCharacters(item.totalCharacters) }),
    duration: formatCompactAppDuration(item.totalDurationMs),
  }
  const primary = props.sortBy ?? 'count'
  const secondary = Object.entries(labels).filter(([key]) => key !== primary).map(([, value]) => value)
  if (app) {
    secondary.push(t('overview.avgCharsPerUse', {
      count: formatCount(Math.round(app.totalCharacters / Math.max(1, app.usageCount))),
    }))
  }
  return {
    app,
    key: 'modelName' in item ? item.modelName : item.platform + ':' + item.appKey,
    name: 'modelName' in item ? item.modelName : item.appName,
    subKey: app && app.appKey.trim().toLowerCase() !== app.appName.trim().toLowerCase() ? app.appKey : '',
    primary: labels[primary],
    secondary: secondary.join(' · '),
    share,
    width,
  }
}))
const top = computed(() => rows.value[0])
</script>

<template>
  <div v-if="top?.app" class="app-summary-strip">
    <div class="summary-cell">
      <div class="summary-label">{{ t('overview.activeApps') }}</div>
      <div class="summary-value">{{ t('overview.appsCountUnit', { count: formatCount(rows.length) }) }}</div>
    </div>
    <div class="summary-cell">
      <div class="summary-label">{{ t('overview.mostUsedApp') }}</div>
      <div class="summary-value summary-top-app truncate">
        <AppIcon
          :platform="top.app.platform"
          :app-key="top.app.appKey"
          :app-name="top.app.appName"
          size="sm"
        />
        <span class="truncate">{{ top.app.appName }}</span>
        <span class="summary-sub">{{ top.share }}%</span>
      </div>
    </div>
    <div class="summary-cell">
      <div class="summary-label">{{ t('overview.periodTotal') }}</div>
      <div class="summary-value">
        {{ t('overview.countUnit', { count: formatCount(totals.usageCount) }) }}
        · {{ t('overview.charsUnit', { count: formatCharacters(totals.totalCharacters) }) }}
        · {{ formatCompactAppDuration(totals.totalDurationMs) }}
      </div>
    </div>
  </div>

  <div class="app-list">
    <div v-for="(row, index) in rows" :key="row.key" class="app-row">
      <div class="app-main">
        <AppIcon
          v-if="row.app"
          :platform="row.app.platform"
          :app-key="row.app.appKey"
          :app-name="row.name"
          size="md"
        />
        <div class="app-info">
          <div class="app-title-line">
            <span class="app-rank">{{ index + 1 }}.</span>
            <span class="app-name">{{ row.name }}</span>
            <span v-if="showPlatform && row.app?.platform" class="platform-tag">
              {{ formatPlatformLabel(row.app.platform) }}
            </span>
            <span v-if="row.subKey" class="app-key">{{ row.subKey }}</span>
          </div>
          <div class="app-bar-track">
            <div class="app-bar-fill" :style="{ width: row.width + '%' }" />
          </div>
        </div>
      </div>
      <div class="app-metrics">
        <div class="app-metric-primary">
          {{ row.primary }}
          <span class="app-share">({{ row.share }}%)</span>
        </div>
        <div class="app-metric-secondary">{{ row.secondary }}</div>
      </div>
    </div>
  </div>
</template>

<style scoped>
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

.platform-tag {
  flex-shrink: 0;
  padding: 1px 6px;
  border-radius: 999px;
  font-size: 10px;
  font-weight: 500;
  color: var(--color-text-secondary);
  background: var(--color-bg-tertiary);
}
</style>
