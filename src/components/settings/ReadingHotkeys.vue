<script setup lang="ts">
import { computed, onMounted, reactive } from 'vue'
import { invoke } from '@tauri-apps/api/core'
import { NSwitch, useMessage } from 'naive-ui'
import { useI18n } from 'vue-i18n'
import { useSettingsStore } from '../../stores/settings'
import { formatHotkey } from '../../utils/hotkey'
import { isWindows } from '../../utils/platform'
import HotkeyField from './HotkeyField.vue'
import SettingRow from './SettingRow.vue'

defineProps<{ supported: boolean }>()
const { t } = useI18n()
const store = useSettingsStore()
const message = useMessage()

// Highest priority first. Defaults match crates/voicex-core/src/settings/hotkey.rs. A summary without
// a binding stays available from the tray and reserves no key.
const bindings = [
  {
    action: 'read', key: 'ttsHotkeyConfig', enabled: 'ttsEnabled',
    label: 'reading.hotkey', help: isWindows ? 'reading.hotkeyNoteWindows' : 'reading.hotkeyNote',
    defaultKey: isWindows ? '82|6400|0' : '82|2304|0'
  },
  {
    action: 'translate', key: 'ttsTranslateHotkeyConfig', enabled: 'ttsTranslateEnabled',
    label: 'reading.translateHotkey', help: isWindows ? 'reading.translateHotkeyNoteWindows' : 'reading.translateHotkeyNote',
    defaultKey: isWindows ? '84|6400|0' : '84|2304|0'
  },
  {
    action: 'summary', key: 'ttsSummaryHotkeyConfig', enabled: 'ttsSummaryEnabled',
    label: 'reading.summaryTitle', help: 'reading.summaryHotkeyNote', defaultKey: null
  }
] as const

type Binding = typeof bindings[number]
type Action = Binding['action']
interface Status {
  conflictsWithDictation: boolean
  conflictsWithReading: boolean
  conflictsWithTranslation: boolean
  display: string | null
}
const statuses = reactive<Partial<Record<Action, Status>>>({})
const revisions = { read: 0, translate: 0, summary: 0 }

function conflict(action: Action) {
  const status = statuses[action]
  if (!status) return ''
  if (action === 'read') return status.conflictsWithDictation ? t('reading.hotkeyConflict') : ''
  if (action === 'translate') {
    if (status.conflictsWithDictation) return t('reading.translateHotkeyConflictDictation')
    if (status.conflictsWithReading) return t('reading.translateHotkeyConflictReading')
    return ''
  }
  if (status.conflictsWithDictation) return t('reading.summaryConflictDictation')
  if (status.conflictsWithReading) return t('reading.summaryConflictRead')
  if (status.conflictsWithTranslation) return t('reading.summaryConflictTranslate')
  return ''
}

const rows = computed(() => bindings.map(binding => {
  const { action, key, defaultKey } = binding
  const config = store.settings[key]
  const display = action === 'summary' ? null : statuses[action]?.display
  return {
    binding, config, conflict: conflict(action),
    display: display ?? formatHotkey(config ?? defaultKey) ?? t('reading.trayOnly')
  }
}))

async function refresh({ action }: Binding) {
  const revision = ++revisions[action]
  try {
    const status = await invoke<Status>(`${action}_selection_hotkey_status`)
    if (revision === revisions[action]) statuses[action] = status
  } catch (error) {
    console.error('Failed to read hotkey status', action, error)
  }
}

async function apply(binding: Binding, change: { config: string | null } | { enabled: boolean }) {
  const { action } = binding
  const status = await invoke<Status>(`apply_${action}_selection_hotkey`, {
    config: store.settings[binding.key],
    enabled: store.settings[binding.enabled],
    ...change
  })
  // Ignore status reads started before this binding was applied.
  revisions[action]++
  statuses[action] = status
  if ('config' in change) store.updateSetting(binding.key, change.config)
  else store.updateSetting(binding.enabled, change.enabled)
  // A winning binding can displace or restore any lower-priority action.
  await Promise.all(bindings.slice(bindings.indexOf(binding) + 1).map(refresh))
}

async function toggle(binding: Binding, enabled: boolean) {
  try {
    await apply(binding, { enabled })
  } catch (error) {
    console.error('Failed to toggle hotkey', binding.action, error)
    message.error(t('input.hotkeyChangeFailed'))
  }
}

onMounted(() => Promise.all(bindings.map(refresh)))
</script>

<template>
  <template v-for="{ binding, config, display, conflict } in rows" :key="binding.action">
    <SettingRow class="wide-control" :label="t(binding.label)" :help="t(binding.help)">
      <HotkeyField
        :value="display"
        :empty="!config && !binding.defaultKey"
        :clearable="!!config"
        :record-disabled="!store.settings[binding.enabled] || !supported"
        :apply="config => apply(binding, { config })"
      />
      <NSwitch
        :value="store.settings[binding.enabled]"
        :disabled="!supported"
        @update:value="value => toggle(binding, value)"
      />
    </SettingRow>
    <div v-if="conflict" class="settings-callout">{{ conflict }}</div>
  </template>
</template>
