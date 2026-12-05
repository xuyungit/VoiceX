<script setup lang="ts">
import { computed, onMounted, ref } from 'vue'
import { useI18n } from 'vue-i18n'
import { NButton, NSwitch, useMessage } from 'naive-ui'
import { invoke } from '@tauri-apps/api/core'
import SettingsSection from '../components/settings/SettingsSection.vue'
import SettingRow from '../components/settings/SettingRow.vue'
import { usePermissionsStore, PERMISSION_KINDS, type PermissionKind } from '../stores/permissions'
import { autostartNotice, isAutostartEnabled, isAutostartSwitchDisabled, type AutostartState } from '../utils/autostart'

const { t } = useI18n()
const message = useMessage()
const permissionsStore = usePermissionsStore()

const autostart = ref<AutostartState | null>(null)
const autostartLoading = ref(false)
const autostartSaving = ref(false)
const autostartError = ref('')

const autostartOn = computed(() => isAutostartEnabled(autostart.value))
const autostartSwitchDisabled = computed(() => isAutostartSwitchDisabled(autostart.value))
const notice = computed(() => autostartNotice(autostart.value))

async function loadAutostart() {
  autostartLoading.value = true
  try {
    autostart.value = await invoke<AutostartState>('autostart_status')
    autostartError.value = ''
  } catch (err) {
    autostart.value = null
    autostartError.value = String(err)
    console.error('[autostart] status failed:', err)
  } finally {
    autostartLoading.value = false
  }
}

async function setAutostart(enabled: boolean) {
  autostartSaving.value = true
  try {
    autostart.value = await invoke<AutostartState>('autostart_set', { enabled })
    autostartError.value = ''
  } catch (err) {
    message.error(t('general.actionFailed', { error: String(err) }))
    // The system refused; show what it actually says rather than the wish.
    await loadAutostart()
  } finally {
    autostartSaving.value = false
  }
}

async function openLoginItems() {
  try {
    await invoke('autostart_open_settings')
  } catch (err) {
    message.error(String(err))
  }
}

// Windows reports accessibility and input monitoring as not applicable; those
// rows would only add noise there.
const permissionKinds = computed<PermissionKind[]>(() => {
  const snapshot = permissionsStore.snapshot
  if (!snapshot) return []
  return PERMISSION_KINDS.filter((kind) => snapshot[kind] !== 'notApplicable')
})

const isMac = computed(() => permissionsStore.snapshot?.platform === 'macos')

function stateLabel(kind: PermissionKind) {
  const state = permissionsStore.snapshot?.[kind]
  if (state === 'granted') return t('permissions.stateGranted')
  if (state === 'notDetermined') return t('permissions.stateNotDetermined')
  return t('permissions.stateDenied')
}

function actionLabel(kind: PermissionKind) {
  const state = permissionsStore.snapshot?.[kind]
  if (kind === 'microphone' && state === 'notDetermined' && isMac.value) return t('permissions.allow')
  if (kind === 'microphone' || !isMac.value) return t('permissions.openSettings')
  return t('permissions.grant')
}

async function fixPermission(kind: PermissionKind) {
  try {
    await permissionsStore.grant(kind)
  } catch (err) {
    message.error(t('permissions.actionFailed', { error: String(err) }))
  }
}

onMounted(() => {
  loadAutostart()
  permissionsStore.check()
})
</script>

<template>
  <div class="page settings-page">
    <div class="page-header">
      <h1 class="page-title">{{ t('general.title') }}</h1>
    </div>

    <SettingsSection :title="t('general.startup')">
      <SettingRow :label="t('general.launchAtLogin')" :help="t('general.launchAtLoginNote')">
        <template #status>
          <div v-if="autostartError" class="is-warning">{{ t('general.statusFailed', { error: autostartError }) }}</div>
          <div v-else-if="notice" class="is-warning">{{ t(notice.messageKey) }}</div>
        </template>
        <NButton v-if="notice?.settingsLabelKey" size="small" @click="openLoginItems">
          {{ t(notice.settingsLabelKey) }}
        </NButton>
        <NSwitch
          :value="autostartOn"
          :loading="autostartLoading || autostartSaving"
          :disabled="autostartSwitchDisabled"
          @update:value="setAutostart"
        />
      </SettingRow>
    </SettingsSection>

    <SettingsSection :title="t('general.permissions')" :help="t('general.permissionsNote')">
      <SettingRow v-for="kind in permissionKinds" :key="kind" :label="t(`permissions.${kind}`)">
        <template #status>
          <div>{{ t(`permissions.${kind}Desc`) }} · {{ stateLabel(kind) }}</div>
        </template>
        <NButton
          v-if="permissionsStore.snapshot?.[kind] !== 'granted'"
          size="small"
          @click="fixPermission(kind)"
        >
          {{ actionLabel(kind) }}
        </NButton>
      </SettingRow>
    </SettingsSection>
  </div>
</template>
