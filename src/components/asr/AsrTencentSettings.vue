<script setup lang="ts">
import { computed } from 'vue'
import { NInput, NSelect } from 'naive-ui'
import { useI18n } from 'vue-i18n'
import { useSettingsStore } from '../../stores/settings'
import { buildModelOptions } from '../../utils/asrModels'
import SettingsSection from '../settings/SettingsSection.vue'
import SettingRow from '../settings/SettingRow.vue'

const store = useSettingsStore()
const { t } = useI18n()
const fields = [
  { key: 'tencentAsrAppId', label: 'App ID', help: 'asr.tencentAppIdNote', secret: false },
  { key: 'tencentAsrSecretId', label: 'Secret ID', help: 'asr.tencentSecretIdNote', secret: true },
  { key: 'tencentAsrSecretKey', label: 'Secret Key', secret: true }
] as const
const modelOptions = computed(() => buildModelOptions('tencent', 'realtime', '', t))
</script>

<template>
  <SettingsSection :title="t('asr.tencentConfiguration')">
    <SettingRow v-for="field in fields" :key="field.key" :label="field.label"
      :help="'help' in field ? t(field.help) : undefined">
      <NInput :value="store.settings[field.key]" :type="field.secret ? 'password' : 'text'"
        :input-props="{ 'aria-label': field.label, autocomplete: 'off' }"
        show-password-on="click" size="small"
        @update:value="store.updateSetting(field.key, $event)" />
    </SettingRow>
    <SettingRow :label="t('asr.model')">
      <NSelect :value="store.settings.tencentAsrModel" :options="modelOptions" size="small"
        @update:value="store.updateSetting('tencentAsrModel', $event)" />
    </SettingRow>
  </SettingsSection>
</template>
