<script setup lang="ts">
import { computed, ref, watch } from 'vue'
import { NButton, NInput, NSelect, NTooltip, type SelectOption } from 'naive-ui'
import { useI18n } from 'vue-i18n'
import { useSettingsStore } from '../../stores/settings'
import type { ReadingVoices } from '../../utils/readingVoices'
import { buildVoiceLanguageOptions, filterTtsVoiceOption, primaryVoiceLanguage } from '../../utils/ttsVoices'
import SettingRow from './SettingRow.vue'

const props = defineProps<{ list: ReadingVoices; translation?: boolean }>()
const { t, locale } = useI18n()
const settingsStore = useSettingsStore()
const {
  source, voices, options, loading, unavailable, customVoiceOnly, refresh,
  isCloud, isEdge, isSeed3, readingVoice, translationVoice,
} = props.list
const selected = props.translation ? translationVoice : readingVoice
const label = computed(() => props.translation ? t('reading.translateVoice') : t('reading.voiceLabel'))
const allowTypedId = computed(() => isCloud.value && !isEdge.value && source.value.provider !== 'deepseek')
const voiceLanguage = ref('')
watch(source, () => { voiceLanguage.value = '' })

const voiceLanguageOptions = computed(() => [
  { label: t('reading.voiceAllLanguages'), value: '' },
  ...buildVoiceLanguageOptions(voices.value, locale.value)
])

const target = computed(() => primaryVoiceLanguage(settingsStore.settings.ttsTranslateTargetLanguage))

function selectedVoiceOption(value: string | number) {
  return options.value.find(voice => voice.value === value) ?? { label: String(value), value }
}

const voiceOptions = computed<SelectOption[]>(() => {
  if (props.translation) {
    const matching: SelectOption[] = options.value.filter(voice => isSeed3.value || voice.language === target.value)
    // Preserve an explicit override even after the target language changes.
    const id = translationVoice.value
    if (id && !matching.some(option => option.value === id)) matching.unshift(selectedVoiceOption(id))
    return [{ label: t('reading.translateVoiceFollow'), value: '' }, ...matching]
  }
  if (isEdge.value && voiceLanguage.value) {
    return options.value.filter(voice => voice.language === voiceLanguage.value)
  }
  return isCloud.value ? options.value : [{ label: t('reading.voiceDefault'), value: '' }, ...options.value]
})

const voiceNote = computed(() => {
  if (props.translation) return t('reading.translateVoiceNote')
  if (isEdge.value) return t('reading.edgeVoiceNote') + ' ' + t('reading.edgeStreamNote')
  if (customVoiceOnly.value) return t('reading.aliyunCustomVoiceNote')
  if (isCloud.value) return t('reading.cloudSpeakerNote')
  return readingVoice.value ? t('reading.voiceNote') : t('reading.voiceNoteDefault')
})

const translationHint = computed(() => {
  if (!props.translation || unavailable.value || isSeed3.value) return ''
  const id = translationVoice.value || readingVoice.value
  if (!id) return isCloud.value ? '' : t('reading.translateVoiceSayNote')
  const voice = voices.value.find(candidate => candidate.id === id)
  if (!voice || primaryVoiceLanguage(voice.language) === target.value) return ''
  return t('reading.translateVoiceMismatch', { voice: voice.name, language: voice.language })
})
</script>

<template>
  <SettingRow v-if="!translation && isEdge" :label="t('reading.voiceLanguage')">
    <NSelect
      v-model:value="voiceLanguage"
      :options="voiceLanguageOptions"
      :filter="filterTtsVoiceOption"
      :loading="loading"
      :aria-label="t('reading.voiceLanguage')"
      filterable
      size="small"
    />
  </SettingRow>

  <SettingRow :label="label" :help="voiceNote">
    <NInput
      v-if="customVoiceOnly"
      v-model:value="selected"
      size="small"
      :placeholder="translation ? t('reading.translateVoiceFollow') : 'cosyvoice-v3.5-flash-vd-...'"
    />
    <NSelect
      v-else
      v-model:value="selected"
      :options="voiceOptions"
      :filter="filterTtsVoiceOption"
      :fallback-option="translation ? undefined : selectedVoiceOption"
      :placeholder="t('reading.voiceSearchPlaceholder')"
      :aria-label="label"
      :loading="!translation && loading"
      :disabled="unavailable"
      :tag="allowTypedId"
      filterable
      size="small"
    />
    <NTooltip v-if="!translation && isEdge">
      <template #trigger>
        <NButton
          size="small"
          quaternary
          class="icon-button"
          :disabled="loading"
          :aria-label="t('reading.refreshVoices')"
          @click="refresh"
        >
          <svg viewBox="0 0 16 16" width="14" height="14" aria-hidden="true" :class="{ spinning: loading }">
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
      {{ t('reading.refreshVoices') }}
    </NTooltip>
  </SettingRow>

  <div v-if="translationHint" class="settings-callout">{{ translationHint }}</div>
</template>
