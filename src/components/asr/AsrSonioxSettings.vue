<script setup lang="ts">
import { isValidSonioxEndpointDelay } from '../../utils/sonioxSettings'
import AsrModelSelect from './AsrModelSelect.vue'
import { NInput, NInputNumber } from 'naive-ui'
import { useI18n } from 'vue-i18n'
import { useSetting } from '../../stores/settings'
import SettingsSection from '../settings/SettingsSection.vue'
import SettingRow from '../settings/SettingRow.vue'

const { t } = useI18n()

const sonioxApiKey = useSetting('sonioxApiKey')
const sonioxModel = useSetting('sonioxModel')
const sonioxLanguage = useSetting('sonioxLanguage')
const sonioxMaxEndpointDelayMs = useSetting('sonioxMaxEndpointDelayMs')
</script>

<template>
  <SettingsSection :title="t('asr.sonioxConfiguration')" :help="t('asr.sonioxConfigurationSub')">
    <SettingRow :label="t('asr.apiCredentials')" :help="t('asr.sonioxApiKeyNote')">
      <NInput
        v-model:value="sonioxApiKey"
        type="password"
        show-password-on="click"
        :placeholder="t('asr.enterProviderApiKey', { provider: 'Soniox' })"
      />
    </SettingRow>
    <SettingRow :label="t('asr.model')" :help="t('asr.sonioxModelNote')">
      <AsrModelSelect v-model:value="sonioxModel" provider="soniox" mode="realtime" />
    </SettingRow>
    <SettingRow :label="t('asr.languageHint')" :help="t('asr.sonioxLanguageNote')">
      <NInput v-model:value="sonioxLanguage" placeholder="zh, en" />
    </SettingRow>
    <SettingRow :label="t('asr.sonioxMaxEndpointDelay')" :help="t('asr.sonioxMaxEndpointDelayNote')">
      <template #status>
        <div v-if="!isValidSonioxEndpointDelay(sonioxMaxEndpointDelayMs)" class="is-warning" role="alert">
          {{ t('asr.sonioxMaxEndpointDelayInvalid', { value: sonioxMaxEndpointDelayMs }) }}
        </div>
      </template>
      <NInputNumber
        v-model:value="sonioxMaxEndpointDelayMs"
        :validator="isValidSonioxEndpointDelay"
        :status="isValidSonioxEndpointDelay(sonioxMaxEndpointDelayMs) ? undefined : 'error'"
        :placeholder="t('asr.serviceDefault')"
        class="compact"
        clearable
      />
    </SettingRow>
  </SettingsSection>
</template>

<style scoped>
@import '../../styles/asr-settings.css';
</style>
