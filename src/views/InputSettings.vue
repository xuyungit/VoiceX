<script setup lang="ts">
import { ref, computed, watch, onMounted, onBeforeUnmount } from 'vue'
import { invoke } from '@tauri-apps/api/core'
import { listen, type UnlistenFn } from '@tauri-apps/api/event'
import { NButton, NSelect, NInputNumber, NCheckbox, NSwitch, NTooltip } from 'naive-ui'
import { useI18n } from 'vue-i18n'
import { useSetting, useSettingsStore, type AppSettings } from '../stores/settings'
import { usePostEditStore } from '../stores/postEdit'
import { formatDictationHotkey } from '../utils/hotkey'
import type { OutputMuteStatus } from '../utils/outputMute'
import type { PostEditTestSnapshot } from '../types/postEdit'
import SettingsSection from '../components/settings/SettingsSection.vue'
import SettingRow from '../components/settings/SettingRow.vue'
import HelpTip from '../components/settings/HelpTip.vue'
import HotkeyField from '../components/settings/HotkeyField.vue'
import AppIcon from '../components/AppIcon.vue'
import { useAppIconStore } from '../stores/appIcons'
import {
  exceedsRecordingHardLimit,
  resolveAsrRecordingHardLimitMinutes
} from '../utils/providerOptions'

type TextInjectionModeValue = AppSettings['textInjectionMode']
type TextInjectionOverride = AppSettings['textInjectionOverrides'][number]
type TextInjectionOverrideSelectValue = TextInjectionModeValue | 'default'

interface RecentTargetApp {
  platform: string
  appName: string
  matchKind: string
  matchValue: string
  displayName: string | null
  processName: string | null
  bundleId: string | null
  appUserModelId?: string | null
  executablePath: string | null
  lastSeenAt: string | null
}

interface InjectionAppRow extends RecentTargetApp {
  key: string
  overrideMode: TextInjectionModeValue | null
  overrideSkipRestore: boolean | null
}

const settingsStore = useSettingsStore()
const postEditStore = usePostEditStore()
const appIconStore = useAppIconStore()
const { t } = useI18n()
const recentTargetApps = ref<RecentTargetApp[]>([])
const postEditTest = ref<PostEditTestSnapshot | null>(null)
const postEditTestError = ref<string | null>(null)
let postEditTestTimer: ReturnType<typeof setInterval> | null = null
let postEditTestRequest = 0
// Observation internals help when adapting apps; users only see the switch.
const showPostEditDiagnostics = import.meta.env.DEV
const postEditEnabled = computed({
  get: () => postEditStore.enabled,
  set: (value: boolean) => { void postEditStore.setEnabled(value) }
})

async function refreshPostEditTest() {
  const request = ++postEditTestRequest
  try {
    const result = await invoke<PostEditTestSnapshot>('get_post_edit_test_status')
    if (!inputSettingsDisposed && request === postEditTestRequest) {
      postEditTest.value = result
      postEditTestError.value = null
    }
  } catch (error) {
    if (!inputSettingsDisposed && request === postEditTestRequest) postEditTestError.value = String(error)
  }
}

watch(() => postEditStore.settings?.mode, () => { if (showPostEditDiagnostics) void refreshPostEditTest() })

const loadingRecentTargetApps = ref(false)
let unlistenRecentTargetApps: UnlistenFn | null = null

const textInjectionMode = useSetting('textInjectionMode')

const injectionOptions = computed(() => [
  { label: t('input.pasteboard'), value: 'pasteboard' },
  { label: t('input.typing'), value: 'typing' }
])

const translationTriggerMode = useSetting('translationTriggerMode')

const doubleTapWindowMs = computed({
  get: () => settingsStore.settings.doubleTapWindowMs,
  set: (v: number | null) => {
    const value = Math.round(Math.max(250, Math.min(700, Number(v ?? 400))))
    settingsStore.updateSetting('doubleTapWindowMs', value)
  }
})

const translationEnabled = useSetting('translationEnabled')

// Mirrors can_open_double_tap_window in src-tauri/src/state.rs: the double tap
// only does something when translation is on and bound to it.
const doubleTapActive = computed(() =>
  translationEnabled.value && translationTriggerMode.value === 'double_tap'
)

const gestureLegend = computed(() => [
  { gesture: t('input.gestureTap'), action: t('input.actionHandsFree') },
  { gesture: t('input.gestureHold'), action: t('input.actionPushToTalk') },
  ...(doubleTapActive.value
    ? [{ gesture: t('input.gestureDoubleTap'), action: t('input.actionTranslate') }]
    : [])
])

const translationTriggerOptions = computed(() => [
  { label: t('input.translationTriggerDoubleTap'), value: 'double_tap' },
  { label: t('input.translationTriggerOff'), value: 'off' }
])

const maxRecordingOptions = computed(() => [
  { label: t('asr.noLimit'), value: 0 },
  { label: t('asr.oneMinute'), value: 1 },
  { label: t('asr.fiveMinutes'), value: 5 },
  { label: t('asr.tenMinutes'), value: 10 },
  { label: t('asr.thirtyMinutes'), value: 30 }
])

const maxRecordingMinutes = useSetting('maxRecordingMinutes')

const hudTransparent = computed({
  get: () => settingsStore.settings.hudTransparent,
  set: (v: boolean) => {
    settingsStore.updateSetting('hudTransparent', v)
    void settingsStore.forceSaveSettings()
  }
})

const outputMuteStatus = ref<OutputMuteStatus | null>(null)
const outputMuteQueryError = ref<string | null>(null)
let unlistenOutputMute: UnlistenFn | null = null
let inputSettingsDisposed = false

const playRecordingReadySound = useSetting('playRecordingReadySound')

const muteOutputWhileRecording = computed({
  get: () => settingsStore.settings.muteOutputWhileRecording,
  set: (v: boolean) => {
    settingsStore.updateSetting('muteOutputWhileRecording', v)
    void settingsStore.forceSaveSettings()
  }
})

// Only problems are worth a line: a device that cannot be muted would
// otherwise look muted to someone who just turned the switch on.
const outputMuteHint = computed(() => {
  const status = outputMuteStatus.value
  if (outputMuteQueryError.value) return t('input.muteWhileRecordingError', { message: outputMuteQueryError.value })
  if (!status) return null
  if (status.recoveryError) return t('input.muteRecoveryError', { message: status.recoveryError })
  // Offline devices are silently restored by the backend when they reconnect;
  // only warn in settings when a currently connected device is still waiting.
  const activePendingRestores = status.pendingRestores.filter(d => !d.disconnected)
  if (activePendingRestores.length) {
    const devices = activePendingRestores.map(d => d.error ? `${d.device}: ${d.error}` : d.device).join('; ')
    return t('input.muteRestorePending', { devices })
  }
  if (!muteOutputWhileRecording.value && !status.recording) return null
  if (status.support === 'unsupported') {
    return t('input.muteWhileRecordingUnsupported', { device: status.device })
  }
  if (status.support === 'error') {
    return t('input.muteWhileRecordingError', { message: status.message })
  }
  if (status.support === 'no_device') return t('input.muteNoOutputDevice')
  return null
})

let muteQuery = 0

function applyOutputMuteStatus(status: OutputMuteStatus) {
  if (inputSettingsDisposed || status.revision < (outputMuteStatus.value?.revision ?? 0)) return
  outputMuteStatus.value = status
  outputMuteQueryError.value = null
}

async function refreshOutputMuteStatus() {
  const request = ++muteQuery
  const previous = outputMuteStatus.value
  try {
    const status = await invoke<OutputMuteStatus>('get_output_mute_status')
    applyOutputMuteStatus(status)
  } catch (error) {
    // A newer status event supersedes a pending query failure.
    if (!inputSettingsDisposed && request === muteQuery && outputMuteStatus.value === previous) {
      outputMuteQueryError.value = String(error)
    }
  }
}

const asrRecordingHardLimitMinutes = computed(() =>
  resolveAsrRecordingHardLimitMinutes(settingsStore.settings)
)

const showMaxRecordingDurationLimitHint = computed(() =>
  exceedsRecordingHardLimit(maxRecordingMinutes.value, asrRecordingHardLimitMinutes.value)
)

const maxRecordingDurationLimitHint = computed(() => {
  if (!showMaxRecordingDurationLimitHint.value || asrRecordingHardLimitMinutes.value == null) {
    return null
  }

  return t('asr.maxRecordingDurationProviderCapNote', {
    minutes: asrRecordingHardLimitMinutes.value
  })
})

interface InputDevice {
  uid: string
  name: string
  isDefault: boolean
}

const devices = ref<InputDevice[]>([])
const deviceOptions = computed(() =>
  devices.value.map((d) => ({
    label: d.isDefault ? t('input.defaultDevice', { name: d.name }) : d.name,
    value: d.uid
  }))
)
const selectedDevice = ref<string | null>(null)
const loadingDevices = ref(false)
const devicesLoaded = ref(false)
// "System Default" is always listed, so it alone means nothing can record.
const noInputDevice = computed(() =>
  devicesLoaded.value && devices.value.every((d) => d.isDefault)
)

const textInjectionOverrideMap = computed(() => {
  const overrideMap = new Map<string, TextInjectionOverride>()
  for (const overrideItem of settingsStore.settings.textInjectionOverrides) {
    overrideMap.set(getAppRuleKey(overrideItem), overrideItem)
  }
  return overrideMap
})

function compareAppRows(a: InjectionAppRow, b: InjectionAppRow) {
  if (a.lastSeenAt && b.lastSeenAt) {
    return new Date(b.lastSeenAt).getTime() - new Date(a.lastSeenAt).getTime()
  }
  if (a.lastSeenAt) return -1
  if (b.lastSeenAt) return 1
  return a.appName.localeCompare(b.appName)
}

const injectionAppRows = computed<InjectionAppRow[]>(() => {
  const rows = new Map<string, InjectionAppRow>()

  for (const app of recentTargetApps.value) {
    const key = getAppRuleKey(app)
    const override = textInjectionOverrideMap.value.get(key)
    rows.set(key, {
      ...app,
      key,
      overrideMode: override?.mode ?? null,
      overrideSkipRestore: override ? (override.skipClipboardRestore ?? false) : null
    })
  }

  for (const overrideItem of settingsStore.settings.textInjectionOverrides) {
    const key = getAppRuleKey(overrideItem)
    const existing = rows.get(key)
    if (existing) {
      existing.overrideMode = overrideItem.mode
      existing.overrideSkipRestore = overrideItem.skipClipboardRestore ?? false
      if (!existing.appName) {
        existing.appName = overrideItem.appName
      }
      continue
    }

    rows.set(key, {
      key,
      platform: overrideItem.platform,
      appName: overrideItem.appName,
      matchKind: overrideItem.matchKind,
      matchValue: overrideItem.matchValue,
      displayName: overrideItem.appName,
      processName: overrideItem.matchKind === 'process_name' ? overrideItem.matchValue : null,
      bundleId: overrideItem.matchKind === 'bundle_id' ? overrideItem.matchValue : null,
      appUserModelId: overrideItem.matchKind === 'app_user_model_id' ? overrideItem.matchValue : null,
      executablePath:
        overrideItem.matchKind === 'executable_path' ? overrideItem.matchValue : null,
      lastSeenAt: null,
      overrideMode: overrideItem.mode,
      overrideSkipRestore: overrideItem.skipClipboardRestore ?? false
    })
  }

  return Array.from(rows.values()).sort(compareAppRows)
})

const configuredInjectionAppRows = computed(() =>
  injectionAppRows.value.filter((app) => app.overrideMode !== null).sort(compareAppRows)
)

const recentUnconfiguredAppRows = computed(() =>
  injectionAppRows.value.filter((app) => app.overrideMode === null).sort(compareAppRows)
)

const overrideGroups = computed(() =>
  [
    { key: 'configured', title: t('input.configuredApps'), rows: configuredInjectionAppRows.value },
    { key: 'recent', title: t('input.recentApps'), rows: recentUnconfiguredAppRows.value }
  ].filter((group) => group.rows.length > 0)
)

async function applyHotkey(config: string | null) {
  // Clearing restores the platform default. Keep the saved key if applying fails.
  await invoke('apply_hotkey_config', { config })
  settingsStore.updateSetting('hotkeyConfig', config)
}

watch(
  () => settingsStore.settings.inputDeviceUid,
  (uid) => {
    if (uid && uid !== selectedDevice.value) {
      selectedDevice.value = uid
    }
  }
)

async function applyDevice(uid: string | null) {
  if (!uid) return
  settingsStore.updateSetting('inputDeviceUid', uid)
  try {
    await invoke('set_input_device', { uid })
  } catch (error) {
    console.error('Failed to set input device:', error)
  }
}

watch(
  () => selectedDevice.value,
  (uid) => {
    if (uid) {
      applyDevice(uid)
    }
  }
)

// A manual refresh or an app update can overtake a refresh started on focus.
let deviceRequest = 0
let recentAppsRequest = 0

async function refreshDevices() {
  const request = ++deviceRequest
  loadingDevices.value = true
  try {
    const result = await invoke<InputDevice[]>('get_input_devices')
    if (inputSettingsDisposed || request !== deviceRequest) return
    devices.value = result
    devicesLoaded.value = true
    const preferred = settingsStore.settings.inputDeviceUid
    const selected = result.find(d => d.uid === preferred) ?? result.find(d => d.isDefault) ?? result[0]
    selectedDevice.value = selected?.uid ?? null
  } catch (error) {
    if (request === deviceRequest) console.error('Failed to load input devices:', error)
  } finally {
    if (request === deviceRequest) loadingDevices.value = false
  }
}

async function loadRecentTargetApps() {
  const request = ++recentAppsRequest
  loadingRecentTargetApps.value = true
  try {
    const apps = await invoke<RecentTargetApp[]>('get_recent_target_apps')
    if (!inputSettingsDisposed && request === recentAppsRequest) recentTargetApps.value = apps
  } catch (error) {
    if (inputSettingsDisposed || request !== recentAppsRequest) return
    console.error('Failed to load recent target apps:', error)
    recentTargetApps.value = []
  } finally {
    if (request === recentAppsRequest) loadingRecentTargetApps.value = false
  }
}

// Startup settings and event subscriptions can finish in either order.
// Wait for the saved device before resolving a fallback.
const listenersReady = ref(false)
const inputReady = computed(() => listenersReady.value && !settingsStore.isLoading)
watch([inputReady, muteOutputWhileRecording], ([ready], [wasReady]) => {
  if (!ready) return
  if (wasReady) void refreshOutputMuteStatus()
  else refreshInputSettings()
})

function refreshInputSettings() {
  void loadRecentTargetApps()
  void refreshOutputMuteStatus()
  void refreshDevices()
}

// Restoring the window can fire both focus and visibilitychange before paint.
let refreshFrame: number | undefined
function scheduleRefresh() {
  if (!inputReady.value || document.hidden || refreshFrame !== undefined) return
  refreshFrame = requestAnimationFrame(() => {
    refreshFrame = undefined
    if (!document.hidden) refreshInputSettings()
  })
}

// While nothing can record, look again every few seconds so a microphone
// plugged in with this page open clears the warning without a click.
const NO_DEVICE_POLL_MS = 3000
let noDevicePollTimer: ReturnType<typeof setInterval> | null = null
watch(noInputDevice, (missing) => {
  if (missing && !noDevicePollTimer) {
    noDevicePollTimer = setInterval(() => {
      if (!document.hidden && !loadingDevices.value) void refreshDevices()
    }, NO_DEVICE_POLL_MS)
  } else if (!missing && noDevicePollTimer) {
    clearInterval(noDevicePollTimer)
    noDevicePollTimer = null
  }
})

function getAppRuleKey(app: {
  platform: string
  matchKind: string
  matchValue: string
}) {
  return [
    app.platform.trim().toLowerCase(),
    app.matchKind.trim(),
    app.matchValue.trim().toLowerCase()
  ].join('::')
}

function getInjectionModeLabel(mode: TextInjectionModeValue) {
  return mode === 'typing' ? t('input.typing') : t('input.pasteboard')
}

function getOverrideOptions() {
  return [
    {
      label: t('input.followDefaultMode', {
        mode: getInjectionModeLabel(textInjectionMode.value)
      }),
      value: 'default'
    },
    { label: t('input.pasteboard'), value: 'pasteboard' },
    { label: t('input.typing'), value: 'typing' }
  ]
}

function updateTextInjectionOverride(
  app: InjectionAppRow,
  value: TextInjectionOverrideSelectValue | null
) {
  const key = getAppRuleKey(app)
  const existingSkipRestore = settingsStore.settings.textInjectionOverrides.find(
    (overrideItem) => getAppRuleKey(overrideItem) === key
  )?.skipClipboardRestore
  const nextOverrides = settingsStore.settings.textInjectionOverrides.filter(
    (overrideItem) => getAppRuleKey(overrideItem) !== key
  )

  if (value === 'pasteboard' || value === 'typing') {
    nextOverrides.push({
      platform: app.platform,
      appName: app.appName,
      matchKind: app.matchKind,
      matchValue: app.matchValue,
      mode: value,
      skipClipboardRestore: existingSkipRestore ?? false
    })
  }

  settingsStore.updateSetting('textInjectionOverrides', nextOverrides)
}

function updateSkipClipboardRestore(app: InjectionAppRow, checked: boolean) {
  const key = getAppRuleKey(app)
  const nextOverrides = settingsStore.settings.textInjectionOverrides.map((overrideItem) =>
    getAppRuleKey(overrideItem) === key
      ? { ...overrideItem, skipClipboardRestore: checked }
      : overrideItem
  )

  settingsStore.updateSetting('textInjectionOverrides', nextOverrides)
}

function getAppIdentityLabel(app: InjectionAppRow) {
  if (app.appUserModelId) {
    return t('input.appUserModelIdValue', { value: app.appUserModelId })
  }
  if (app.bundleId) {
    return t('input.bundleIdValue', { value: app.bundleId })
  }
  if (app.processName) {
    return t('input.processNameValue', { value: app.processName })
  }
  return app.platform
}

function getAppUsageLabel(app: InjectionAppRow) {
  if (!app.lastSeenAt) {
    return t('input.savedOverride')
  }

  return t('input.lastCapturedAt', {
    time: new Intl.DateTimeFormat(undefined, {
      month: 'short',
      day: 'numeric',
      hour: '2-digit',
      minute: '2-digit'
    }).format(new Date(app.lastSeenAt))
  })
}

onMounted(async () => {
  // App.vue preloads this for the history tabs. Retry a failed load on entry.
  if (postEditStore.error) void postEditStore.load()
  if (showPostEditDiagnostics) {
    void refreshPostEditTest()
    postEditTestTimer = setInterval(() => {
      if (postEditStore.enabled && !document.hidden) void refreshPostEditTest()
    }, 1000)
  }
  const unlistenMute = await listen<OutputMuteStatus>('audio:output-mute-status', event => {
    applyOutputMuteStatus(event.payload)
  })
  if (inputSettingsDisposed) { unlistenMute(); return }
  unlistenOutputMute = unlistenMute
  const unlistenRecent = await listen('input:recent-target-apps-updated', () => {
    appIconStore.invalidateMissing()
    void loadRecentTargetApps()
  })
  if (inputSettingsDisposed) { unlistenRecent(); return }
  unlistenRecentTargetApps = unlistenRecent
  window.addEventListener('focus', scheduleRefresh)
  document.addEventListener('visibilitychange', scheduleRefresh)
  listenersReady.value = true
})

onBeforeUnmount(() => {
  inputSettingsDisposed = true
  if (refreshFrame !== undefined) cancelAnimationFrame(refreshFrame)
  if (postEditTestTimer) clearInterval(postEditTestTimer)
  if (noDevicePollTimer) clearInterval(noDevicePollTimer)
  unlistenOutputMute?.()
  if (unlistenRecentTargetApps) {
    unlistenRecentTargetApps()
    unlistenRecentTargetApps = null
  }
  window.removeEventListener('focus', scheduleRefresh)
  document.removeEventListener('visibilitychange', scheduleRefresh)
})
</script>

<template>
  <div class="page settings-page">
    <div class="page-header">
      <h1 class="page-title">{{ t('input.title') }}</h1>
    </div>

    <SettingsSection :title="t('input.hotkeys')">
      <template #extra>
        <ul class="gesture-legend">
          <li v-for="item in gestureLegend" :key="item.gesture" class="info-pill">
            <span class="info-pill-label">{{ item.gesture }}</span>
            <span class="info-pill-value">{{ item.action }}</span>
          </li>
        </ul>
      </template>

      <SettingRow :label="t('input.recordingHotkey')" :help="t('input.recordingHotkeyNote')">
        <HotkeyField
          :value="formatDictationHotkey(settingsStore.settings.hotkeyConfig)"
          :clearable="!!settingsStore.settings.hotkeyConfig"
          :clear-label="t('input.restoreDefaultHotkey')"
          :apply="applyHotkey"
        />
      </SettingRow>

      <SettingRow
        :label="t('input.translationTrigger')"
        :help="t('input.translationTriggerNote')"
        :disabled="!translationEnabled"
      >
        <template v-if="!translationEnabled" #status>
          <span>{{ t('input.translationNeedsLlm') }}</span>
        </template>
        <NSelect
          v-model:value="translationTriggerMode"
          :options="translationTriggerOptions"
          size="small"
          :disabled="!translationEnabled"
        />
      </SettingRow>

      <SettingRow
        :label="t('input.doubleTapWindow')"
        :help="t('input.doubleTapWindowNote')"
        :disabled="!doubleTapActive"
      >
        <NInputNumber
          v-model:value="doubleTapWindowMs"
          class="compact"
          size="small"
          :min="250"
          :max="700"
          :step="10"
          :show-button="false"
          :disabled="!doubleTapActive"
        >
          <template #suffix>ms</template>
        </NInputNumber>
      </SettingRow>
    </SettingsSection>

    <SettingsSection :title="t('input.recording')">
      <SettingRow :label="t('input.inputDevice')">
        <template v-if="noInputDevice" #status>
          <span class="is-warning">{{ t('input.noInputDevice') }}</span>
        </template>
        <NSelect
          v-model:value="selectedDevice"
          :options="deviceOptions"
          :loading="loadingDevices"
          :placeholder="t('input.selectInputDevice')"
          size="small"
        />
        <NTooltip>
          <template #trigger>
            <NButton
              size="small"
              quaternary
              class="icon-button"
              :disabled="loadingDevices"
              :aria-label="t('input.refreshDevices')"
              @click="refreshDevices"
            >
              <svg viewBox="0 0 16 16" width="14" height="14" aria-hidden="true" :class="{ spinning: loadingDevices }">
                <path
                  d="M13.5 8a5.5 5.5 0 1 1-1.61-3.89M13.5 2.5v3h-3"
                  fill="none"
                  stroke="currentColor"
                  stroke-width="1.5"
                  stroke-linecap="round"
                  stroke-linejoin="round"
                />
              </svg>
            </NButton>
          </template>
          {{ t('input.refreshDevices') }}
        </NTooltip>
      </SettingRow>

      <SettingRow :label="t('input.recordingReadySound')" :help="t('input.recordingReadySoundNote')">
        <NSwitch v-model:value="playRecordingReadySound" />
      </SettingRow>

      <SettingRow :label="t('input.muteWhileRecording')" :help="t('input.muteWhileRecordingNote')">
        <template
          v-if="(muteOutputWhileRecording && outputMuteStatus && 'device' in outputMuteStatus) || outputMuteHint"
          #status
        >
          <span v-if="muteOutputWhileRecording && outputMuteStatus && 'device' in outputMuteStatus">
            {{ t('input.muteOutputDevice', { device: outputMuteStatus.device }) }}
          </span>
          <span v-if="outputMuteHint" class="is-warning">{{ outputMuteHint }}</span>
        </template>
        <NSwitch v-model:value="muteOutputWhileRecording" />
      </SettingRow>

      <SettingRow :label="t('asr.maxRecordingDuration')" :help="t('asr.maxRecordingDurationNote')">
        <template v-if="maxRecordingDurationLimitHint" #status>
          <span class="is-warning">{{ maxRecordingDurationLimitHint }}</span>
        </template>
        <NSelect
          v-model:value="maxRecordingMinutes"
          :options="maxRecordingOptions"
          class="compact"
          size="small"
        />
      </SettingRow>
    </SettingsSection>

    <SettingsSection :title="t('input.textInjection')">
      <SettingRow :label="t('input.injectionMode')" :help="t('input.injectionModeNote')">
        <NSelect v-model:value="textInjectionMode" :options="injectionOptions" size="small" />
      </SettingRow>

      <SettingRow :label="t('input.postEditSwitch')" :help="t('input.postEditSwitchNote')">
        <template v-if="postEditStore.error || showPostEditDiagnostics" #status>
          <span v-if="postEditStore.error" class="is-warning">{{ postEditStore.error }}</span>
          <template v-if="showPostEditDiagnostics">
            <span v-if="postEditTest?.enabled">
              {{ t(`input.postEditStatus.${postEditTest.status}`) }}
              <template v-if="postEditTest.reason !== 'none'"> · {{ t(`input.postEditReason.${postEditTest.reason}`) }}</template>
              <template v-if="postEditTest.nativeCode !== null"> ({{ postEditTest.nativeCode }})</template>
            </span>
            <span v-if="postEditTest?.insertions !== null && postEditTest?.insertions !== undefined">
              {{ t('input.postEditCounts', { insertions: postEditTest.insertions, deletions: postEditTest.deletions, substitutions: postEditTest.substitutions }) }}
            </span>
            <span v-if="postEditTest?.strategy && postEditTest.rangeEvidence">
              {{ t('input.postEditObservationDetail', {
                strategy: t(`input.postEditStrategies.${postEditTest.strategy}`),
                evidence: t(`input.postEditEvidence.${postEditTest.rangeEvidence}`),
                seconds: ((postEditTest.lastObservedMs ?? 0) / 1000).toFixed(1)
              }) }}
            </span>
            <span v-if="postEditTestError" class="is-warning">{{ t('input.postEditError', { message: postEditTestError }) }}</span>
          </template>
        </template>
        <NSwitch v-model:value="postEditEnabled" :loading="postEditStore.saving" :disabled="!postEditStore.settings" />
      </SettingRow>

      <div class="overrides">
        <div class="overrides-head">
          <span class="overrides-title">{{ t('input.appOverrides') }}</span>
          <HelpTip :text="t('input.appOverridesNote')" />
        </div>

        <template v-if="injectionAppRows.length > 0">
          <div
            v-for="group in overrideGroups"
            :key="group.key"
            class="override-group"
          >
            <div class="override-group-title">{{ group.title }}</div>
            <ul class="override-list">
              <li v-for="app in group.rows" :key="app.key" class="override-item">
                <AppIcon
                  class="override-badge"
                  :platform="app.platform"
                  :app-key="app.bundleId ?? app.processName"
                  :app-user-model-id="app.appUserModelId"
                  :bundle-id="app.bundleId"
                  :executable-path="app.executablePath"
                  :app-name="app.appName"
                  size="md"
                />
                <div class="override-copy">
                  <div class="override-name">{{ app.appName }}</div>
                  <div class="override-meta">
                    {{ getAppIdentityLabel(app) }} · {{ getAppUsageLabel(app) }}
                  </div>
                  <div v-if="app.overrideMode === 'pasteboard'" class="override-restore">
                    <NCheckbox
                      size="small"
                      :checked="app.overrideSkipRestore ?? false"
                      @update:checked="(checked: boolean) => updateSkipClipboardRestore(app, checked)"
                    >
                      {{ t('input.skipClipboardRestore') }}
                    </NCheckbox>
                    <HelpTip :text="t('input.skipClipboardRestoreNote')" />
                  </div>
                </div>
                <NSelect
                  :value="app.overrideMode ?? 'default'"
                  :options="getOverrideOptions()"
                  size="small"
                  class="override-select"
                  @update:value="(value) => updateTextInjectionOverride(app, value as TextInjectionOverrideSelectValue)"
                />
              </li>
            </ul>
          </div>
        </template>

        <div v-else class="overrides-empty">
          <div class="overrides-empty-title">
            {{ loadingRecentTargetApps ? t('input.loadingRecentApps') : t('input.appOverridesEmpty') }}
          </div>
          <div>{{ t('input.appOverridesEmptyNote') }}</div>
        </div>
      </div>
    </SettingsSection>

    <SettingsSection :title="t('input.overlay')" :help="t('input.overlaySub')">
      <SettingRow :label="t('input.translucent')" :help="t('input.translucentNote')">
        <NSwitch v-model:value="hudTransparent" />
      </SettingRow>
    </SettingsSection>
  </div>
</template>

<style scoped>
.gesture-legend {
  display: flex;
  flex-wrap: wrap;
  gap: 6px;
  list-style: none;
}

.overrides {
  display: flex;
  flex-direction: column;
  gap: var(--spacing-md);
  padding: 14px 0 var(--spacing-lg);
  border-top: 1px solid var(--color-divider);
}

.overrides-head {
  display: flex;
  align-items: center;
  gap: 6px;
  font-weight: 500;
}

.override-group {
  display: flex;
  flex-direction: column;
  gap: 6px;
}

.override-group-title {
  font-size: var(--font-xs);
  color: var(--color-text-tertiary);
}

.override-list {
  list-style: none;
}

.override-item {
  display: flex;
  align-items: center;
  gap: var(--spacing-md);
  padding: 10px 0;
}

.override-item + .override-item {
  border-top: 1px solid var(--color-divider);
}

.override-badge {
  align-self: flex-start;
  margin-top: 2px;
}

.override-copy {
  flex: 1;
  min-width: 0;
  display: flex;
  flex-direction: column;
  gap: 2px;
}

.override-name {
  font-weight: 500;
  color: var(--color-text-primary);
}

.override-meta {
  font-size: var(--font-xs);
  color: var(--color-text-tertiary);
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
}

.override-restore {
  display: flex;
  align-items: center;
  gap: 2px;
  margin-top: 4px;
}

.override-select {
  width: 220px;
  flex: 0 0 220px;
}

.overrides-empty {
  padding: 6px 0 4px;
  font-size: var(--font-xs);
  color: var(--color-text-tertiary);
}

.overrides-empty-title {
  margin-bottom: 2px;
  font-size: var(--font-md);
  font-weight: 500;
  color: var(--color-text-secondary);
}

@media (max-width: 760px) {
  .override-item {
    flex-wrap: wrap;
  }

  .override-select {
    width: 100%;
    flex: 1 1 100%;
  }
}
</style>
