<script setup lang="ts">
import AsrModelSelect from './AsrModelSelect.vue'
import { NInput } from 'naive-ui'
import { useI18n } from 'vue-i18n'
import { useSetting } from '../../stores/settings'
import SettingsSection from '../settings/SettingsSection.vue'
import SettingRow from '../settings/SettingRow.vue'

const { t } = useI18n()

const cohereApiKey = useSetting('cohereApiKey')
const cohereModel = useSetting('cohereModel')
const cohereLanguage = useSetting('cohereLanguage')
</script>

<template>
  <SettingsSection :title="t('asr.cohereConfiguration')" :help="t('asr.cohereConfigurationSub')">
    <SettingRow :label="t('asr.apiCredentials')" :help="t('asr.cohereApiKeyNote')">
      <NInput
        v-model:value="cohereApiKey"
        type="password"
        show-password-on="click"
        :placeholder="t('asr.enterProviderApiKey', { provider: 'Cohere' })"
      />
    </SettingRow>
    <SettingRow :label="t('asr.model')" :help="t('asr.cohereModelNote')">
      <AsrModelSelect v-model:value="cohereModel" provider="cohere" mode="batch" />
    </SettingRow>
    <SettingRow :label="t('asr.languageHint')" :help="t('asr.cohereLanguageNote')">
      <NInput v-model:value="cohereLanguage" placeholder="zh" />
    </SettingRow>
  </SettingsSection>
</template>

<style scoped>
@import '../../styles/asr-settings.css';
</style>
