<script setup lang="ts">
import { computed, onBeforeUnmount, ref } from 'vue'
import { invoke } from '@tauri-apps/api/core'
import { NButton, NInput, NSelect, NSwitch, useMessage } from 'naive-ui'
import { useI18n } from 'vue-i18n'
import { createCopyText } from '../utils/clipboard'
import { useRouter } from 'vue-router'
import { useSetting, useSettingsStore } from '../stores/settings'
import { buildLlmProviderOptions, selectedLlmLabel } from '../utils/llmOptions'
import { getDefaultPrompt, isBuiltInDefaultPrompt } from '../utils/llmPrompts'
import { detailMarker, summaryDetails, summaryPrompts, summaryTemplateState } from '../utils/summaryReading'
import { isMacOS, isWindows } from '../utils/platform'
import { SEED_TTS_2 } from '../utils/ttsOptions'
import { useReadingVoices } from '../utils/readingVoices'
import readingOptions from '../shared/readingOptions.json'
import readingLimits from '../shared/readingLimits.json'
import SettingsSection from '../components/settings/SettingsSection.vue'
import SettingRow from '../components/settings/SettingRow.vue'
import ReadingEngineSettings from '../components/settings/ReadingEngineSettings.vue'
import ReadingHotkeys from '../components/settings/ReadingHotkeys.vue'
import ReadingPrompt from '../components/settings/ReadingPrompt.vue'
import ReadingVoicePicker from '../components/settings/ReadingVoicePicker.vue'

const selectionReadingSupported = isMacOS || isWindows

const settingsStore = useSettingsStore()
const { t, locale } = useI18n()
const copyText = createCopyText(useMessage(), t)
const router = useRouter()

const voiceList = useReadingVoices(locale)
const { source, isSeed3 } = voiceList
const volcTtsResourceId = useSetting('volcTtsResourceId')

const DIAGNOSE_COUNTDOWN_S = 5
const diagnoseCountdown = ref(0)
const diagnoseReport = ref<string>('')
const diagnoseError = ref('')
let diagnoseTimer: number | null = null
const showAdvanced = ref(false)

const clipboardFallback = useSetting('ttsClipboardFallback')

const clipboardFallbackNote = computed(() =>
  isWindows ? t('reading.clipboardFallbackNoteWindows') : t('reading.clipboardFallbackNote')
)

// --- Translate and read -----------------------------------------------------

const readingLengthOptions = computed(() => [
  { label: t('reading.lengthUnlimited'), value: 0 },
  ...readingLimits.maxCharsOptions.map(value => ({ label: `${value / 1000}K`, value }))
])
const readMaxChars = useSetting('ttsReadMaxChars')
const translateMaxChars = useSetting('ttsTranslateMaxChars')

type PromptLocale = Parameters<typeof getDefaultPrompt>[1]
const resolvedLocale = computed<PromptLocale>(() => (locale.value === 'zh-CN' ? 'zh-CN' : 'en-US'))

const languageOptions = computed(() =>
  readingOptions.languages.map(([value, key]) => ({ label: t(key), value }))
)
const sourceLanguageOptions = computed(() => [
  { label: t('reading.langAuto'), value: 'auto' },
  ...languageOptions.value
])

const clipboardWhenNoSelection = useSetting('ttsClipboardWhenNoSelection')

const summaryDefault = computed(() => summaryPrompts(locale.value).template)
const summaryTemplate = computed({
  get: () => settingsStore.settings.ttsSummaryPromptTemplate ?? summaryDefault.value,
  set: (value: string) => settingsStore.updateSetting('ttsSummaryPromptTemplate', value === summaryDefault.value ? null : value)
})
const summaryState = computed(() => summaryTemplateState(summaryTemplate.value))
const summaryHint = computed(() => {
  if (summaryState.value === 'custom') return t('reading.detailCustom')
  if (summaryState.value !== 'linked') return t('reading.promptInvalid')
  return t('reading.detailHints.' + settingsStore.settings.ttsSummaryDetail)
})

const translateSourceLanguage = useSetting('ttsTranslateSourceLanguage')
const translateTargetLanguage = useSetting('ttsTranslateTargetLanguage')
const translatePromptTemplate = useSetting('ttsTranslatePromptTemplate')
const translateCopyToClipboard = useSetting('ttsTranslateCopyToClipboard')
const translateSaveHistory = useSetting('ttsTranslateSaveHistory')
const ttsLlmProviderKey = useSetting('ttsLlmProviderKey')
const preprocessEnabled = useSetting('ttsPreprocessEnabled')
const preprocessPromptTemplate = useSetting('ttsPreprocessPromptTemplate')

// The same list as the LLM page, plus "follow": credentials and model names
// stay there, this page only picks which one reading uses.
const activeReadingModel = computed(() => selectedLlmLabel(t, settingsStore.settings, ttsLlmProviderKey.value))
const llmProviderOptions = computed(() => [
  { label: t('reading.llmFollow'), value: 'follow' },
  ...buildLlmProviderOptions(t, settingsStore.settings.llmCustomEndpoints)
])

async function runDiagnostics() {
  diagnoseError.value = ''
  diagnoseReport.value = ''
  // Clicking the button puts VoiceX in front, so a read now would only ever
  // find our own window. Count down while the user switches back.
  diagnoseCountdown.value = DIAGNOSE_COUNTDOWN_S
  diagnoseTimer = window.setInterval(() => {
    diagnoseCountdown.value -= 1
    if (diagnoseCountdown.value <= 0 && diagnoseTimer !== null) {
      clearInterval(diagnoseTimer)
      diagnoseTimer = null
    }
  }, 1000)

  try {
    const report = await invoke('diagnose_selection', {
      delayMs: DIAGNOSE_COUNTDOWN_S * 1000
    })
    diagnoseReport.value = JSON.stringify(report, null, 2)
  } catch (error) {
    diagnoseError.value = error instanceof Error ? error.message : String(error)
  } finally {
    diagnoseCountdown.value = 0
    if (diagnoseTimer !== null) {
      clearInterval(diagnoseTimer)
      diagnoseTimer = null
    }
  }
}

onBeforeUnmount(() => {
  if (diagnoseTimer !== null) {
    clearInterval(diagnoseTimer)
    diagnoseTimer = null
  }
})
</script>

<template>
  <div class="page settings-page">
    <div class="page-header">
      <h1 class="page-title">{{ t('reading.title') }}</h1>
    </div>

    <div v-if="!selectionReadingSupported" class="settings-callout">{{ t('reading.unsupportedPlatform') }}</div>

    <!-- The feature itself comes first — whether it is on, and which key. Both
         are independent of the engine, which follows as one card together
         with everything that belongs to it. -->
    <SettingsSection :title="t('reading.general')" :help="t('reading.generalSub')">
      <ReadingHotkeys :supported="selectionReadingSupported" />

      <SettingRow :label="t('reading.clipboardWhenNoSelection')" :help="t('reading.clipboardWhenNoSelectionNote')">
        <NSwitch
          v-model:value="clipboardWhenNoSelection"
          :disabled="!selectionReadingSupported"
          size="small"
        />
      </SettingRow>
    </SettingsSection>

    <ReadingEngineSettings :voice-list="voiceList" />

    <SettingsSection :title="t('reading.readingModel')">
      <SettingRow :label="t('reading.llmProvider')" :help="t('reading.llmProviderNote')">
        <template #status>
          <div>
            <div class="reading-model">{{ activeReadingModel }}</div>
            <NButton text size="tiny" class="inline-link" @click="router.push('/llm-settings')">
              {{ t('reading.llmProviderLink') }}
            </NButton>
          </div>
        </template>
        <NSelect
          v-model:value="ttsLlmProviderKey"
          :options="llmProviderOptions"
          size="small"
        />
      </SettingRow>
    </SettingsSection>

    <SettingsSection :title="t('reading.lengthTitle')" :help="t('reading.lengthNote')">
      <SettingRow :label="t('reading.readMaxChars')" :help="t('reading.readMaxCharsNote')">
        <NSelect v-model:value="readMaxChars" :options="readingLengthOptions" size="small" />
      </SettingRow>
      <SettingRow :label="t('reading.translateMaxChars')" :help="t('reading.translateMaxCharsNote')">
        <NSelect v-model:value="translateMaxChars" :options="readingLengthOptions" size="small" />
      </SettingRow>
      <SettingRow :label="t('reading.summaryMaxChars')" :help="t('reading.summaryMaxCharsNote')">
        <NSelect :value="settingsStore.settings.ttsSummaryMaxChars" :options="readingLengthOptions" size="small"
          @update:value="settingsStore.updateSetting('ttsSummaryMaxChars', $event)" />
      </SettingRow>
    </SettingsSection>

    <SettingsSection :title="t('reading.summaryTitle')" :help="t('reading.summaryHelp')">
      <SettingRow :label="t('reading.detailLevel')">
        <template #status>{{ summaryHint }}</template>
        <div class="summary-levels" role="group" :aria-label="t('reading.detailLevel')">
          <button v-for="level in summaryDetails" :key="level" type="button"
            :aria-pressed="settingsStore.settings.ttsSummaryDetail === level"
            :disabled="summaryState !== 'linked'"
            @click="settingsStore.updateSetting('ttsSummaryDetail', level)">
            {{ t('reading.details.' + level) }}
          </button>
        </div>
      </SettingRow>
      <ReadingPrompt v-model="summaryTemplate" :label="t('reading.summaryPrompt')"
        :help="t('reading.summaryPromptNote', { marker: detailMarker })"
        :default-text="summaryDefault" :customized="settingsStore.settings.ttsSummaryPromptTemplate !== null"
        :detail="settingsStore.settings.ttsSummaryDetail" />
    </SettingsSection>

    <SettingsSection :title="t('reading.translateTitle')" :help="t('reading.translateSub')">
      <SettingRow :label="t('reading.sourceLanguage')" :help="t('reading.sourceLanguageNote')">
        <NSelect
          v-model:value="translateSourceLanguage"
          :options="sourceLanguageOptions"
          size="small"
        />
      </SettingRow>

      <SettingRow :label="t('reading.targetLanguage')" :help="t('reading.targetLanguageNote')">
        <NSelect
          v-model:value="translateTargetLanguage"
          :options="languageOptions"
          size="small"
        />
      </SettingRow>

      <ReadingVoicePicker :list="voiceList" translation />

      <SettingRow :label="t('reading.translateClipboard')" :help="t('reading.translateClipboardNote')">
        <NSwitch v-model:value="translateCopyToClipboard" />
      </SettingRow>

      <SettingRow :label="t('reading.translateHistory')" :help="t('reading.translateHistoryNote')">
        <NSwitch v-model:value="translateSaveHistory" />
      </SettingRow>

      <ReadingPrompt v-model="translatePromptTemplate" :label="t('reading.translatePrompt')"
        :help="t('reading.translatePromptNote', { limit: translateMaxChars === 0 ? t('reading.lengthUnlimited') : translateMaxChars })"
        :default-text="getDefaultPrompt('ttsTranslate', resolvedLocale)"
        :customized="!translatePromptTemplate.trim() || !isBuiltInDefaultPrompt('ttsTranslate', translatePromptTemplate)" />
    </SettingsSection>

    <SettingsSection :title="t('reading.preprocessTitle')" :help="t('reading.preprocessSub')">
      <SettingRow :label="t('reading.preprocessEnabled')" :help="t('reading.preprocessEnabledNote')">
        <NSwitch v-model:value="preprocessEnabled" />
      </SettingRow>

      <ReadingPrompt v-model="preprocessPromptTemplate" :label="t('reading.preprocessPrompt')"
        :help="t('reading.preprocessEnabledNote')" :default-text="getDefaultPrompt('ttsPreprocess', resolvedLocale)"
        :customized="!preprocessPromptTemplate.trim() || !isBuiltInDefaultPrompt('ttsPreprocess', preprocessPromptTemplate)" />
    </SettingsSection>

    <SettingsSection v-if="settingsStore.settings.enableDiagnostics" :title="t('reading.diagnostics')" :help="t('reading.diagnosticsSub')">
      <SettingRow :label="t('reading.diagnosticsRun')" :help="t('reading.diagnosticsHint')">
        <div class="control-group">
          <NButton
            :loading="diagnoseCountdown > 0"
            :disabled="diagnoseCountdown > 0"
            size="small"
            @click="runDiagnostics"
          >
            {{
              diagnoseCountdown > 0
                ? t('reading.diagnosticsCountdown', { seconds: diagnoseCountdown })
                : t('reading.diagnosticsRun')
            }}
          </NButton>
          <NButton
            v-if="diagnoseReport"
            quaternary
            size="small"
            @click="copyText(diagnoseReport)"
          >
            {{ t('common.copy') }}
          </NButton>
        </div>
      </SettingRow>

      <pre v-if="diagnoseReport" class="diagnostics-report">{{ diagnoseReport }}</pre>
      <div v-if="diagnoseError" class="settings-callout is-error">{{ diagnoseError }}</div>
    </SettingsSection>

    <SettingsSection :title="t('reading.advanced')" :help="t('reading.advancedSub')">
      <template #extra>
        <NButton
          size="small"
          quaternary
          :aria-expanded="showAdvanced"
          :aria-label="t('reading.advanced')"
          @click="showAdvanced = !showAdvanced"
        >
          <span class="advanced-chevron" :class="{ open: showAdvanced }" aria-hidden="true">›</span>
        </NButton>
      </template>
      <template v-if="showAdvanced">
        <SettingRow v-if="source.provider === 'volcengine' && !isSeed3" :label="t('reading.volcResourceId')" :help="t('reading.volcResourceIdNote')">
          <NInput v-model:value="volcTtsResourceId" size="small" :placeholder="SEED_TTS_2" />
        </SettingRow>
        <SettingRow :label="t('reading.clipboardFallback')" :help="clipboardFallbackNote">
          <NSwitch v-model:value="clipboardFallback" :disabled="!selectionReadingSupported" />
        </SettingRow>
      </template>
    </SettingsSection>
  </div>
</template>

<style scoped>
.summary-levels {
  display: inline-flex;
  gap: 2px;
  background: var(--color-bg-hover);
  padding: 3px;
  border-radius: var(--radius-sm);
}

.summary-levels button {
  padding: 4px 12px;
  font-size: var(--font-sm);
  border-radius: var(--radius-sm);
  color: var(--color-text-secondary);
  cursor: pointer;
}

.summary-levels button[aria-pressed="true"] {
  background: var(--color-field-bg);
  color: var(--color-text-primary);
  box-shadow: 0 1px 3px #0002;
}

.summary-levels button:disabled {
  opacity: 0.5;
  cursor: default;
}

.reading-model {
  overflow-wrap: anywhere;
}

.inline-link {
  vertical-align: baseline;
}

.advanced-chevron {
  display: inline-block;
  font-size: var(--font-lg);
  line-height: 1;
  color: var(--color-text-tertiary);
  transition: transform var(--transition-fast);
}

.advanced-chevron.open {
  transform: rotate(90deg);
}

.diagnostics-report {
  margin: 0;
  padding: 12px 14px;
  border-radius: var(--radius-md);
  background: var(--color-bg-tertiary);
  font-family: var(--font-mono);
  font-size: var(--font-xs);
  line-height: 1.55;
  color: var(--color-text-secondary);
  max-height: 320px;
  overflow: auto;
  white-space: pre;
  user-select: text;
}
</style>
