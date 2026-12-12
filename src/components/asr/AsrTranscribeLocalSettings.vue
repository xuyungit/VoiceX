<script setup lang="ts">
import { computed, onBeforeUnmount, onMounted, ref, watch } from 'vue'
import { NButton, NSelect, NProgress, NDropdown, useDialog } from 'naive-ui'
import { useI18n } from 'vue-i18n'
import { useSettingsStore } from '../../stores/settings'
import { createLocalModelSession } from '../../utils/localModels'
import SettingsSection from '../settings/SettingsSection.vue'
import SettingRow from '../settings/SettingRow.vue'

const settingsStore = useSettingsStore()
const { t } = useI18n()
const dialog = useDialog()
const { status, source, error, loading, busy, refresh, dispose, download, pause, remove } =
  createLocalModelSession('transcribe', message)
const selectedId = ref(settingsStore.settings.transcribeLocalModel)

const model = computed(() => status.value?.models.find(item => item.id === selectedId.value))
const activePhases = ['downloading', 'verifying', 'pausing', 'waitingForIdle']
const downloading = computed(() => !!model.value && activePhases.includes(model.value.phase))
const anyDownload = computed(() => status.value?.models.some(item => activePhases.includes(item.phase)) ?? false)
const current = computed(() => settingsStore.settings.transcribeLocalModel === selectedId.value)
const engineMissingMessage = computed(() => t(import.meta.env.DEV ? 'asr.transcribeLocalDevEngineMissing' : 'asr.managedEngineMissing'))
const progress = computed(() => model.value ? Math.min(100, model.value.downloadedBytes / model.value.downloadBytes * 100) : 0)
const options = computed(() => status.value?.models.map((item, index) => ({
  label: item.label + (index === 0 ? ` · ${t('asr.managedRecommended')}` : ''), value: item.id
})) ?? [])
const sourceOptions = computed(() => [
  { label: t('asr.transcribeLocalSourceHfMirror'), value: 'hfMirror' },
  { label: 'Hugging Face', value: 'huggingface' }
])
const moreOptions = computed(() => [
  { key: 'redownload', label: t('asr.managedRedownload'), disabled: anyDownload.value || busy.value },
  { key: 'clear', label: t('asr.managedClearDownload'), disabled: downloading.value || busy.value || !model.value?.downloadedBytes },
  { key: 'delete', label: t('asr.managedDelete'), disabled: downloading.value || busy.value || model.value?.inUse || !model.value?.diskBytes }
])
const transcribeLocalLanguage = computed({
  get: () => settingsStore.settings.transcribeLocalLanguage,
  set: (v: string) => settingsStore.updateSetting('transcribeLocalLanguage', v)
})
const languageOptions = computed(() => [
  { label: t('asr.qwenLocalLanguageChinese'), value: 'Chinese' },
  { label: t('asr.qwenLocalLanguageEnglish'), value: 'English' },
  { label: t('asr.qwenLocalLanguageAuto'), value: '' }
])

function bytes(value: number) {
  if (value >= 1e9) return `${(value / 1e9).toFixed(2)} GB`
  return `${(value / 1e6).toFixed(1)} MB`
}

function message(reason: unknown) {
  const code = String(reason)
  if (code === 'bundled_engine_missing') return engineMissingMessage.value
  const known: Record<string, string> = {
    model_in_use: 'asr.managedInUse', download_in_progress: 'asr.managedOtherDownload',
    unsupported_platform: 'asr.transcribeLocalUnsupported',
    model_not_installed: 'asr.managedNotInstalled', insufficient_space: 'asr.managedInsufficientSpace',
    update_installing: 'about.updateInstalling'
  }
  return known[code] ? t(known[code]) : code
}

function useModel() {
  void settingsStore.updateSetting('transcribeLocalModel', selectedId.value)
}

function onMore(key: string | number) {
  if (key === 'redownload') void download(selectedId.value, true)
  if (key === 'clear') void remove(selectedId.value, true)
  if (key === 'delete') {
    const id = selectedId.value
    dialog.warning({
      title: t('asr.managedDelete'),
      content: t('asr.managedDeleteConfirm', { model: model.value?.label, size: bytes(model.value?.diskBytes ?? 0) }),
      positiveText: t('common.delete'), negativeText: t('common.cancel'),
      onPositiveClick: () => remove(id, false)
    })
  }
}

watch(() => settingsStore.settings.transcribeLocalModel, value => { selectedId.value = value })

onMounted(refresh)
onBeforeUnmount(dispose)
</script>

<template>
  <SettingsSection :title="t('asr.transcribeLocalConfiguration')" :help="t('asr.transcribeLocalConfigurationSub')">
    <p v-if="status && !status.supported" class="model-notice">{{ t('asr.transcribeLocalUnsupported') }}</p>
    <template v-if="status?.supported">
      <SettingRow :label="t('asr.managedModel')" :help="t('asr.transcribeLocalModelHelp')">
        <NSelect v-model:value="selectedId" :options="options" :loading="loading" size="small" />
      </SettingRow>
      <SettingRow :label="t('asr.managedSource')" :help="t('asr.transcribeLocalSourceHelp')">
        <NSelect v-model:value="source" :options="sourceOptions" :disabled="anyDownload" size="small" />
      </SettingRow>
      <SettingRow :label="t('asr.managedStatus')" :help="t('asr.managedStatusHelp')" :stacked="downloading">
        <template #status>
          <span v-if="model" aria-live="polite">{{ t(`asr.managedPhase.${model.phase}`) }}</span>
          <span v-if="model">{{ t('asr.managedDownloadSize', { size: bytes(model.downloadBytes) }) }}<template v-if="model.diskBytes"> · {{ t('asr.managedDiskSize', { size: bytes(model.diskBytes) }) }}</template></span>
          <span v-if="!status.engineAvailable" class="is-warning">{{ engineMissingMessage }}</span>
          <span v-if="model?.error" class="is-error" role="alert">{{ message(model.error) }}</span>
        </template>
        <div v-if="downloading && model" class="download-progress">
          <NProgress type="line" :percentage="progress" :show-indicator="false" :processing="model.phase === 'downloading'" />
          <div class="download-details"><span>{{ bytes(model.downloadedBytes) }} / {{ bytes(model.downloadBytes) }}</span><span v-if="model.speedBytesPerSecond">{{ bytes(model.speedBytesPerSecond) }}/s</span></div>
        </div>
        <NButton v-if="downloading" size="small" :loading="busy || model?.phase === 'pausing'" @click="pause(selectedId)">{{ t('asr.managedPause') }}</NButton>
        <template v-else>
          <NButton v-if="model?.installed" size="small" :type="current ? 'default' : 'primary'" :disabled="current || busy" @click="useModel">{{ current ? t('asr.managedCurrent') : t('asr.managedUse') }}</NButton>
          <NButton v-else size="small" type="primary" :loading="busy" :disabled="!status.engineAvailable || anyDownload" @click="download(selectedId)">{{ model?.downloadedBytes || model?.phase === 'paused' ? t('asr.managedResume') : t('asr.managedDownload') }}</NButton>
          <NButton v-if="model?.installed && model.downloadedBytes" size="small" :disabled="busy || anyDownload" @click="download(selectedId)">{{ t('asr.managedResume') }}</NButton>
          <NDropdown :options="moreOptions" @select="onMore"><NButton size="small" :disabled="busy">{{ t('asr.managedMore') }}</NButton></NDropdown>
        </template>
      </SettingRow>
    </template>
    <SettingRow v-if="status?.supported" :label="t('asr.qwenLocalLanguage')" :help="t('asr.qwenLocalLanguageNote')">
      <NSelect v-model:value="transcribeLocalLanguage" :options="languageOptions" size="small" />
    </SettingRow>
    <SettingRow v-if="status?.supported" :label="t('asr.managedEngine')" :help="t('asr.transcribeLocalEngineHelp')">
      <span class="engine-version">transcribe.cpp {{ status.engineVersion }}</span>
    </SettingRow>
    <p v-if="error" class="model-notice is-error" role="alert">{{ error }} <NButton text size="tiny" @click="refresh">{{ t('asr.localModelRefresh') }}</NButton></p>
  </SettingsSection>
</template>

<style scoped>
@import '../../styles/asr-settings.css';
.model-notice { padding: 10px 0; color: var(--color-text-secondary); font-size: var(--font-sm); }
.is-error { color: var(--color-error); }
.download-progress { flex: 1; min-width: 180px; }
.download-details { display: flex; justify-content: space-between; margin-top: 4px; font-size: var(--font-xs); color: var(--color-text-tertiary); }
.engine-version { font-size: var(--font-sm); color: var(--color-text-secondary); }
</style>
