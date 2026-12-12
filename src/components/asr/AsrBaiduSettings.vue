<script setup lang="ts">
import { NInput } from 'naive-ui'
import { useI18n } from 'vue-i18n'
import { useSetting } from '../../stores/settings'
import { ASR_MODEL_DEFAULTS } from '../../utils/asrModels'
import SettingsSection from '../settings/SettingsSection.vue'
import SettingRow from '../settings/SettingRow.vue'

const { t } = useI18n()
const apiKey = useSetting('baiduApiKey')
</script>

<template>
  <SettingsSection :title="t('asr.baiduConfiguration')">
    <SettingRow :label="t('asr.apiCredentials')" :help="t('asr.baiduApiKeyNote')">
      <NInput v-model:value="apiKey" type="password" show-password-on="click" size="small" placeholder="bce-v3/…" />
    </SettingRow>
    <SettingRow :label="t('asr.model')">
      <span>{{ ASR_MODEL_DEFAULTS.baidu }}</span>
    </SettingRow>
  </SettingsSection>
</template>
