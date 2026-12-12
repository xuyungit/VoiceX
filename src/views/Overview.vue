<script setup lang="ts">
import { onMounted, computed, ref, watch } from 'vue'
import { useI18n } from 'vue-i18n'
import { useHistoryStore } from '../stores/history'
import { useSettingsStore } from '../stores/settings'
import { useSyncStore } from '../stores/sync'
import { formatDictationHotkey } from '../utils/hotkey'
import { asrProviderLabel } from '../utils/providerOptions'
import { llmProviderLabel } from '../utils/llmOptions'
import type { ActivityMetric, ActivityMode } from '../utils/activityGrid'
import type { AppSortBy, ModelKindTab } from '../utils/overviewUsage'
import OverviewInsights from '../components/OverviewInsights.vue'
import OverviewCore from '../components/OverviewCore.vue'
import PermissionSetupCard from '../components/PermissionSetupCard.vue'
import SegmentedControl from '../components/SegmentedControl.vue'

type OverviewTab = 'core' | 'insights'

const historyStore = useHistoryStore()
const settingsStore = useSettingsStore()
const syncStore = useSyncStore()
const { t } = useI18n()

const activeTab = ref<OverviewTab>('core')
// Retain filters across tab switches without keeping the activity grid mounted.
const activityMetric = ref<ActivityMetric>('chars')
const activityMode = ref<ActivityMode>('daily')
const appSortBy = ref<AppSortBy>('count')
const modelKindTab = ref<ModelKindTab>('asr')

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

    <div id="overview-content" role="tabpanel" :aria-labelledby="'overview-content-' + activeTab" tabindex="0">
      <OverviewCore v-if="activeTab === 'core'" @insights="activeTab = 'insights'" />
      <OverviewInsights
        v-else
        v-model:activity-metric="activityMetric"
        v-model:activity-mode="activityMode"
        v-model:app-sort-by="appSortBy"
        v-model:model-kind-tab="modelKindTab"
      />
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

.header-controls {
  display: flex;
  align-items: center;
  gap: 8px;
  flex-wrap: wrap;
}
</style>
