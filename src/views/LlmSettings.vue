<script setup lang="ts">
import { computed, ref, watch } from 'vue'
import { invoke } from '@tauri-apps/api/core'
import { NInput, NSwitch, NButton, NSelect, NTabs, NTabPane, NTooltip, useDialog } from 'naive-ui'
import { useI18n } from 'vue-i18n'
import type { ResolvedLocale } from '../i18n'
import { useSetting, useSettingsStore, type CustomLlmEndpoint } from '../stores/settings'
import { buildModelCacheKey, shouldAutoFetchModels, useLlmModelCacheStore } from '../stores/llmModels'
import llmModels from '../shared/llmModels.json'
import { getDefaultPrompt } from '../utils/llmPrompts'
import {
  buildLlmApiModeOptions,
  buildLlmProviderOptions,
  buildReasoningEffortOptions,
  buildReasoningPreviewSettings,
  isOfficialOpenAiBaseUrl,
  activeLlmEndpoint,
  providerSelectionKey,
  LLM_PROVIDER_FIELDS,
  ADD_CUSTOM_ENDPOINT_VALUE,
  CUSTOM_ENDPOINT_PREFIX,
  type LlmProviderValue
} from '../utils/llmOptions'
import SettingsSection from '../components/settings/SettingsSection.vue'
import SettingRow from '../components/settings/SettingRow.vue'
import ProbeStatus from '../components/settings/ProbeStatus.vue'
import { diffText } from '../utils/textDiff'
import DiffText from '../components/DiffText.vue'

const settingsStore = useSettingsStore()
const modelCacheStore = useLlmModelCacheStore()
const { t, locale } = useI18n()

interface LlmProviderProbeResult {
  provider: string
  ok: boolean
  responseTimeMs: number | null
  requestText: string
  responseText: string
  expectedMatch: boolean
  errorMessage: string | null
  inputTokens: number | null
  outputTokens: number | null
  reasoningTokens: number | null
  generatedTokens: number | null
  tokensPerSecond: number | null
  reasoningApplied: string
}

interface LlmReasoningPreview {
  // Compact JSON of the fields, '' when nothing is sent.
  fields: string
  source: 'lowest' | 'not_needed' | 'unknown' | 'chosen'
  supportedEfforts: string[]
}

const providerOptions = computed(() =>
  buildLlmProviderOptions(t, settingsStore.settings.llmCustomEndpoints, { includeAddAction: true })
)
const apiModeOptions = computed(() => buildLlmApiModeOptions(t))

// Common settings
const enableLlmCorrection = useSetting('enableLlmCorrection')
const llmProviderType = useSetting('llmProviderType')
const llmPromptTemplate = useSetting('llmPromptTemplate')
const translationPromptTemplate = useSetting('translationPromptTemplate')
const enableLlmHistoryContext = useSetting('enableLlmHistoryContext')
const translationEnabled = useSetting('translationEnabled')

const llmOpenaiServiceTier = useSetting('llmOpenaiServiceTier')
const openaiServiceTierOptions = computed(() => [
  { label: t('llm.openaiServiceTierStandard'), value: 'default' },
  { label: t('llm.openaiServiceTierFast'), value: 'fast' }
])

// Custom-specific: the currently selected named endpoint within llmCustomEndpoints.
const activeCustomEndpoint = computed<CustomLlmEndpoint | null>(() => {
  const { llmCustomEndpoints, llmActiveCustomEndpointId } = settingsStore.settings
  return activeLlmEndpoint(llmCustomEndpoints, llmActiveCustomEndpointId)
})

const llmCustomName = computed({
  get: () => activeCustomEndpoint.value?.name ?? '',
  set: (v: string) => {
    if (activeCustomEndpoint.value) activeCustomEndpoint.value.name = v
  }
})
const llmCustomApiMode = computed({
  get: () => activeCustomEndpoint.value?.apiMode ?? 'chat_completions',
  set: (v: CustomLlmEndpoint['apiMode']) => {
    if (activeCustomEndpoint.value) activeCustomEndpoint.value.apiMode = v
  }
})
const llmCustomExtraBody = computed({
  get: () => activeCustomEndpoint.value?.extraBody ?? '',
  set: (v: string) => {
    if (activeCustomEndpoint.value) activeCustomEndpoint.value.extraBody = v
  }
})
// The backend refuses to send a request whose extra fields do not parse, so
// say so here, where the user can still fix it.
const llmCustomExtraBodyError = computed(() => {
  const raw = llmCustomExtraBody.value.trim()
  if (!raw) return ''
  try {
    const parsed: unknown = JSON.parse(raw)
    if (parsed === null || typeof parsed !== 'object' || Array.isArray(parsed)) {
      return t('llm.extraBodyNotObject')
    }
    return ''
  } catch (error) {
    return `${t('llm.extraBodyInvalid')}: ${(error as Error).message}`
  }
})

// Dropdown selection: maps built-in providers and `custom:<id>` keys onto the
// persisted (llmProviderType, llmActiveCustomEndpointId) pair.
const selectedProviderKey = computed({
  get: () =>
    providerSelectionKey(
      settingsStore.settings.llmProviderType,
      settingsStore.settings.llmCustomEndpoints,
      settingsStore.settings.llmActiveCustomEndpointId
    ),
  set: (key: string) => {
    if (key === ADD_CUSTOM_ENDPOINT_VALUE) {
      addCustomEndpoint()
      return
    }
    if (key.startsWith(CUSTOM_ENDPOINT_PREFIX)) {
      settingsStore.updateSetting('llmProviderType', 'custom')
      settingsStore.updateSetting('llmActiveCustomEndpointId', key.slice(CUSTOM_ENDPOINT_PREFIX.length))
      return
    }
    settingsStore.updateSetting('llmProviderType', key as LlmProviderValue)
  }
})

function addCustomEndpoint() {
  const endpoints = settingsStore.settings.llmCustomEndpoints
  const id = crypto.randomUUID()
  endpoints.push({
    id,
    name: `${t('llm.customDefaultEndpointName')} ${endpoints.length + 1}`,
    baseUrl: '',
    apiKey: '',
    model: '',
    apiMode: 'chat_completions',
    reasoningEffort: '',
    extraBody: ''
  })
  settingsStore.updateSetting('llmProviderType', 'custom')
  settingsStore.updateSetting('llmActiveCustomEndpointId', id)
}

const dialog = useDialog()

function confirmDeleteActiveCustomEndpoint() {
  const endpoint = activeCustomEndpoint.value
  if (!endpoint) return
  dialog.error({
    title: t('llm.deleteCustomEndpoint'),
    content: t('llm.deleteCustomEndpointConfirm', { name: endpoint.name }),
    positiveText: t('common.delete'),
    negativeText: t('common.cancel'),
    onPositiveClick: deleteActiveCustomEndpoint,
  })
}

function deleteActiveCustomEndpoint() {
  const endpoints = settingsStore.settings.llmCustomEndpoints
  const index = endpoints.findIndex((endpoint) => endpoint.id === activeCustomEndpoint.value?.id)
  if (index === -1) return
  endpoints.splice(index, 1)
  if (endpoints.length > 0) {
    const next = endpoints[Math.max(0, index - 1)]
    settingsStore.updateSetting('llmActiveCustomEndpointId', next.id)
  } else {
    settingsStore.updateSetting('llmActiveCustomEndpointId', '')
    settingsStore.updateSetting('llmProviderType', 'volcengine')
  }
}

const isGemini = computed(() => llmProviderType.value === 'gemini')
const isAnthropic = computed(() => llmProviderType.value === 'anthropic')
const isCustom = computed(() => llmProviderType.value === 'custom')
const activePromptTab = ref<'assistant' | 'translation'>('assistant')
const llmProbeLoading = ref(false)
const llmProbeResult = ref<LlmProviderProbeResult | null>(null)
const llmProbeError = ref('')

const builtIn = computed(() => {
  const provider = llmProviderType.value
  return provider === 'custom' ? null : LLM_PROVIDER_FIELDS[provider]
})
const activeBaseUrl = computed({
  get: () => {
    const fields = builtIn.value
    if (!fields) return activeCustomEndpoint.value?.baseUrl ?? ''
    return fields.baseUrl ? settingsStore.settings[fields.baseUrl] : llmModels.geminiBaseUrl
  },
  set: (value: string) => {
    const fields = builtIn.value
    if (fields?.baseUrl) settingsStore.updateSetting(fields.baseUrl, value)
    else if (!fields && activeCustomEndpoint.value) activeCustomEndpoint.value.baseUrl = value
  }
})
const activeApiKey = computed({
  get: () => builtIn.value
    ? settingsStore.settings[builtIn.value.apiKey]
    : activeCustomEndpoint.value?.apiKey ?? '',
  set: (value: string) => {
    if (builtIn.value) settingsStore.updateSetting(builtIn.value.apiKey, value)
    else if (activeCustomEndpoint.value) activeCustomEndpoint.value.apiKey = value
  }
})
const isOfficialOpenai = computed(() =>
  llmProviderType.value === 'openai' && isOfficialOpenAiBaseUrl(activeBaseUrl.value)
)

const selectedModel = computed({
  get: () => (builtIn.value
    ? settingsStore.settings[builtIn.value.model]
    : activeCustomEndpoint.value?.model) || null,
  set: (value: string | null) => {
    const model = value?.trim() ?? ''
    if (builtIn.value) settingsStore.updateSetting(builtIn.value.model, model)
    else if (activeCustomEndpoint.value) activeCustomEndpoint.value.model = model
  }
})

const modelListRequest = computed(() => {
  const provider = llmProviderType.value
  const apiMode = provider === 'custom' ? llmCustomApiMode.value : 'chat_completions'
  const baseUrl = activeBaseUrl.value.trim()
  const apiKey = activeApiKey.value.trim()
  const scope = provider === 'custom' ? (apiMode === 'gemini' ? 'custom-gemini' : 'custom-openai') : provider
  const canLoad = Boolean(baseUrl && (apiKey || provider === 'custom'))
  return {
    canLoad,
    autoFetch: canLoad && autoLoadModelList(provider, baseUrl),
    cacheKey: buildModelCacheKey(scope, baseUrl, apiKey),
    fetchModels: () => invoke<string[]>('list_llm_models', { provider, apiMode, baseUrl, apiKey })
  }
})

// Gateways and custom endpoints start a request only when the user clicks Refresh.
function autoLoadModelList(provider: LlmProviderValue, baseUrl: string): boolean {
  if (provider === 'gemini') return true
  if (provider === 'openai') return isOfficialOpenAiBaseUrl(baseUrl)
  let url: URL
  try {
    url = new URL(baseUrl)
  } catch {
    return false
  }
  if (url.protocol !== 'https:') return false
  const pathname = url.pathname.replace(/\/+$/, '')
  switch (provider) {
    case 'qwen':
      return pathname === '/compatible-mode/v1' && (
        /^(?:dashscope(?:-intl|-us)?|cn-hongkong\.dashscope)\.aliyuncs\.com$/.test(url.hostname) ||
        url.hostname.endsWith('.maas.aliyuncs.com')
      )
    case 'volcengine':
      return pathname === '/api/v3' && /^ark\.[a-z0-9-]+\.volces\.com$/.test(url.hostname)
    case 'deepseek':
      return url.hostname === new URL(llmModels.deepseekBaseUrl).hostname
    case 'anthropic':
      return url.hostname === 'api.anthropic.com'
    default:
      return false
  }
}

const modelListEntry = computed(() => modelCacheStore.getEntry(modelListRequest.value.cacheKey))
const modelOptions = computed(() => (modelListEntry.value?.models ?? []).map(value => ({ value, label: value })))
const modelListLoading = computed(() => modelCacheStore.isLoading(modelListRequest.value.cacheKey))
const modelListError = computed(() => {
  const entry = modelListEntry.value
  return entry?.lastFailedAt != null ? (entry.lastError || t('llm.modelListLastRefreshFailed')) : ''
})
const modelListHelp = computed(() => {
  switch (llmProviderType.value) {
    case 'openai': return isOfficialOpenai.value ? 'llm.openaiModelsNote' : 'llm.openaiGatewayModelsNote'
    case 'gemini': return 'llm.geminiModelsNote'
    case 'custom': return 'llm.customModelsNote'
    default: return 'llm.providerModelsNote'
  }
})

function refreshModelList() {
  const request = modelListRequest.value
  if (request.canLoad) void modelCacheStore.refresh(request.cacheKey, request.fetchModels, { force: true })
}

watch(
  [
    () => modelListRequest.value.cacheKey,
    selectedProviderKey,
    () => settingsStore.isLoading,
    () => modelCacheStore.isLoaded
  ],
  ([key, providerKey, settingsLoading, cacheLoaded], [prevKey, prevProviderKey, wasLoading], onCleanup) => {
    if (!cacheLoaded) {
      void modelCacheStore.ensureLoaded()
      return
    }
    const request = modelListRequest.value
    if (settingsLoading || !request.autoFetch || !shouldAutoFetchModels(modelCacheStore.getEntry(key))) return

    // Keep the request and cache key paired when credentials or provider change.
    const prefetch = () => void modelCacheStore.refresh(request.cacheKey, request.fetchModels)
    if (prevKey !== undefined && key !== prevKey && providerKey === prevProviderKey && !wasLoading) {
      const timer = window.setTimeout(prefetch, 500)
      onCleanup(() => window.clearTimeout(timer))
    } else {
      prefetch()
    }
  },
  { immediate: true }
)

// The reasoning fields the selected provider will be sent, resolved by the
// backend from the page's current values, saved or not.
const reasoningPreview = ref<LlmReasoningPreview | null>(null)
const reasoningPreviewError = ref('')
const REASONING_PREVIEW_DELAY_MS = 180

const activeReasoningEffort = computed({
  get: () => (builtIn.value
    ? settingsStore.settings[builtIn.value.reasoningEffort]
    : activeCustomEndpoint.value?.reasoningEffort) ?? '',
  set: (value: string) => {
    if (builtIn.value) settingsStore.updateSetting(builtIn.value.reasoningEffort, value || null)
    else if (activeCustomEndpoint.value) activeCustomEndpoint.value.reasoningEffort = value
  }
})

const activeReasoningEffortOptions = computed(() =>
  buildReasoningEffortOptions(t, reasoningPreview.value?.supportedEfforts ?? [])
)

watch(
  () => settingsStore.isLoading ? null : buildReasoningPreviewSettings(settingsStore.settings),
  (settings, previous, onCleanup) => {
    if (!settings) return
    let cancelled = false
    const refresh = async () => {
      try {
        const preview = await invoke<LlmReasoningPreview>('preview_llm_reasoning', { settings })
        if (cancelled) return
        reasoningPreview.value = preview
        reasoningPreviewError.value = ''

        const current = activeReasoningEffort.value
        if (current && current !== 'server_default' && !preview.supportedEfforts.includes(current)) {
          activeReasoningEffort.value = ''
        }
      } catch (error) {
        if (cancelled) return
        reasoningPreview.value = null
        reasoningPreviewError.value = error instanceof Error ? error.message : String(error)
      }
    }

    // Switching endpoints needs fresh choices immediately. Edits within one
    // endpoint can wait, but invalidate the old response as soon as typing starts.
    let timer: number | undefined
    if (settings.llmProviderType !== previous?.llmProviderType ||
        settings.llmActiveCustomEndpointId !== previous?.llmActiveCustomEndpointId) {
      reasoningPreview.value = null
      reasoningPreviewError.value = ''
      void refresh()
    } else {
      timer = window.setTimeout(refresh, REASONING_PREVIEW_DELAY_MS)
    }
    onCleanup(() => {
      cancelled = true
      window.clearTimeout(timer)
    })
  },
  { immediate: true }
)

const reasoningPreviewText = computed(() => {
  const preview = reasoningPreview.value
  if (!preview) return reasoningPreviewError.value
  if (preview.source === 'unknown') {
    // Gemini and Anthropic offer neither a level nor extra fields to fill in.
    if (isGemini.value || isAnthropic.value || (isCustom.value && llmCustomApiMode.value === 'gemini')) {
      return t('llm.reasoningPreviewUnknownModel')
    }
    return t(llmCustomExtraBody.value.trim() ? 'llm.reasoningPreviewUnknownExtra' : 'llm.reasoningPreviewUnknown')
  }
  if (preview.fields) return t('llm.reasoningPreviewSends')
  return t(preview.source === 'not_needed' ? 'llm.reasoningPreviewNotNeeded' : 'llm.reasoningPreviewNothing')
})

// Worth a warning color: the lowest setting is not guaranteed.
const reasoningPreviewWarns = computed(() => {
  if (!reasoningPreview.value) return reasoningPreviewError.value !== ''
  return reasoningPreview.value.source === 'unknown' && !llmCustomExtraBody.value.trim()
})

const resolvedLocale = computed<ResolvedLocale>(() => {
  return locale.value === 'zh-CN' ? 'zh-CN' : 'en-US'
})

function resetPrompt() {
  if (activePromptTab.value === 'assistant') {
    llmPromptTemplate.value = getDefaultPrompt('assistant', resolvedLocale.value)
    return
  }
  translationPromptTemplate.value = getDefaultPrompt('translation', resolvedLocale.value)
}

async function runLlmProviderProbe() {
  llmProbeLoading.value = true
  llmProbeError.value = ''
  try {
    await settingsStore.forceSaveSettings()
    llmProbeResult.value = await invoke<LlmProviderProbeResult>('probe_current_llm_provider')
  } catch (error) {
    llmProbeResult.value = null
    llmProbeError.value = error instanceof Error ? error.message : String(error)
  } finally {
    llmProbeLoading.value = false
  }
}

// Verdict for the label beside the test button: green when the model made the
// expected correction, amber when it answered without it, red when it failed.
const probeTone = computed(() => {
  const result = llmProbeResult.value
  if (!result || !result.ok) return 'error'
  return result.expectedMatch ? 'ok' : 'warn'
})

const probeLabel = computed(() => {
  const result = llmProbeResult.value
  if (!result || !result.ok) return t('llm.providerProbeStatusFailed')
  const verdict = result.expectedMatch ? t('llm.providerProbeStatusOk') : t('llm.providerProbeCorrectionUnchecked')
  return result.responseTimeMs !== null ? `${verdict} · ${result.responseTimeMs} ms` : verdict
})

const probeErrorMessage = computed(() => llmProbeError.value || llmProbeResult.value?.errorMessage || '')

const probeDiff = computed(() => {
  const result = llmProbeResult.value
  return result?.responseText ? diffText(result.requestText, result.responseText) : null
})

const probeUsageSummary = computed(() => {
  const result = llmProbeResult.value
  if (!result) return ''
  const parts: string[] = []
  if (result.reasoningTokens !== null) {
    parts.push(`${t('llm.providerProbeReasoningTokens')} ${result.reasoningTokens}`)
  }
  if (result.outputTokens !== null) {
    parts.push(`${t('llm.providerProbeOutputTokens')} ${result.outputTokens}`)
  }
  if (result.generatedTokens !== null) {
    parts.push(`${t('llm.providerProbeTotalGenerated')} ${result.generatedTokens}`)
  }
  if (result.tokensPerSecond !== null) {
    parts.push(`${result.tokensPerSecond.toFixed(1)} tok/s`)
  }
  return parts.join(' · ')
})
</script>

<template>
  <div class="page settings-page">
    <div class="page-header">
      <h1 class="page-title">{{ t('llm.title') }}</h1>
    </div>

    <SettingsSection :title="t('llm.aiCorrection')">
      <SettingRow :label="t('llm.enableAiCorrection')">
        <NSwitch v-model:value="enableLlmCorrection" />
      </SettingRow>
      <SettingRow :label="t('llm.includeRecentInputHistory')" :help="t('llm.includeRecentInputHistorySub')">
        <NSwitch v-model:value="enableLlmHistoryContext" />
      </SettingRow>
      <SettingRow :label="t('llm.enableTranslationMode')" :help="t('llm.enableTranslationModeSub')">
        <NSwitch v-model:value="translationEnabled" />
      </SettingRow>
    </SettingsSection>

    <SettingsSection :title="t('llm.provider')" :help="t('llm.aiCorrectionSub')">
      <template #extra>
        <ProbeStatus v-if="(llmProbeResult || llmProbeError) && !llmProbeLoading" :tone="probeTone" :label="probeLabel">
          <template v-if="llmProbeResult?.requestText" #default>
            <div class="probe-detail-label">{{ t('llm.providerProbeInput') }}</div>
            <div class="probe-detail-text">
              <DiffText v-if="probeDiff" :diff="probeDiff" view="before" />
              <template v-else>{{ llmProbeResult.requestText }}</template>
            </div>
            <div class="probe-detail-label">{{ t('llm.providerProbeOutput') }}</div>
            <div class="probe-detail-text">
              <DiffText v-if="probeDiff" :diff="probeDiff" view="after" />
              <template v-else>{{ t('llm.providerProbeOutputEmpty') }}</template>
            </div>
            <div class="probe-detail-label">{{ t('llm.providerProbeReasoning') }}</div>
            <div class="probe-detail-text mono-inline">
              {{ llmProbeResult.reasoningApplied || t('llm.providerProbeNoReasoningField') }}
            </div>
            <template v-if="probeUsageSummary">
              <div class="probe-detail-label">{{ t('llm.providerProbeUsage') }}</div>
              <div class="probe-detail-text">{{ probeUsageSummary }}</div>
            </template>
          </template>
        </ProbeStatus>
        <NButton
          v-if="builtIn || activeCustomEndpoint"
          size="small"
          :disabled="!modelListRequest.canLoad"
          :loading="modelListLoading"
          @click="refreshModelList"
        >{{ t('llm.modelListRefresh') }}</NButton>
        <NTooltip :delay="400" style="max-width: 280px">
          <template #trigger>
            <NButton :loading="llmProbeLoading" size="small" secondary type="primary" @click="runLlmProviderProbe">
              {{ t('llm.providerProbeAction') }}
            </NButton>
          </template>
          {{ t('llm.providerProbeNote') }}
        </NTooltip>
      </template>

      <div v-if="probeErrorMessage && !llmProbeLoading" class="settings-callout is-error">
        {{ probeErrorMessage }}
      </div>

      <SettingRow :label="t('llm.provider')" :help="t('common.nextDictation')">
        <div class="control-group">
          <NSelect v-model:value="selectedProviderKey" :options="providerOptions" />
          <NTooltip v-if="isCustom && activeCustomEndpoint" :delay="400">
            <template #trigger>
              <NButton quaternary size="small" class="icon-button delete-endpoint" :aria-label="t('llm.deleteCustomEndpoint')" @click="confirmDeleteActiveCustomEndpoint">
                <template #icon>
                  <svg viewBox="0 0 24 24" fill="currentColor" width="16" height="16">
                    <path d="M6 19c0 1.1.9 2 2 2h8c1.1 0 2-.9 2-2V7H6v12zM19 4h-3.5l-1-1h-5l-1 1H5v2h14V4z" />
                  </svg>
                </template>
              </NButton>
            </template>
            {{ t('llm.deleteCustomEndpoint') }}
          </NTooltip>
        </div>
      </SettingRow>

      <SettingRow v-if="builtIn?.baseUrl" :label="t('llm.baseUrl')">
        <NInput :key="builtIn.baseUrl" v-model:value="activeBaseUrl" />
      </SettingRow>

      <template v-if="isCustom">
        <SettingRow v-if="!activeCustomEndpoint" :label="t('llm.customNoEndpointHint')">
          <NButton type="primary" secondary size="small" @click="addCustomEndpoint">
            {{ t('llm.addCustomEndpoint') }}
          </NButton>
        </SettingRow>
        <template v-else>
          <SettingRow :label="t('llm.customEndpointName')" :help="t('llm.customEndpointNameSub')">
            <NInput v-model:value="llmCustomName" :placeholder="t('llm.customEndpointNamePlaceholder')" />
          </SettingRow>
          <SettingRow :label="t('llm.apiMode')" :help="t('llm.customApiModeSub')">
            <NSelect v-model:value="llmCustomApiMode" :options="apiModeOptions" />
          </SettingRow>
          <SettingRow :label="t('llm.baseUrl')" :help="t(llmCustomApiMode === 'gemini' ? 'llm.customGeminiBaseUrlSub' : 'llm.customBaseUrlSub')">
            <NInput
              v-model:value="activeBaseUrl"
              :placeholder="llmCustomApiMode === 'gemini' ? 'https://your-gemini-proxy.example.com' : 'https://your-api.example.com/v1'"
            />
          </SettingRow>
        </template>
      </template>

      <SettingRow v-if="builtIn || activeCustomEndpoint" :label="t('llm.apiKey')">
        <!-- Reset password visibility when the provider or named endpoint changes. -->
        <NInput
          :key="selectedProviderKey"
          v-model:value="activeApiKey"
          type="password"
          show-password-on="click"
          :placeholder="builtIn?.apiKeyPlaceholder || t('llm.enterApiKey')"
        />
      </SettingRow>

      <SettingRow v-if="builtIn || activeCustomEndpoint" :label="t('llm.modelName')" :help="t(modelListHelp)">
        <template #status>
          <div v-if="modelListError" class="is-error" role="status">{{ modelListError }}</div>
        </template>
        <NSelect
          :key="selectedProviderKey"
          v-model:value="selectedModel"
          :options="modelOptions"
          :loading="modelListLoading"
          :placeholder="t('llm.modelListPlaceholder')"
          :menu-props="{ class: 'llm-model-menu' }"
          :title="selectedModel ?? undefined"
          filterable
          tag
        >
          <template v-if="modelListLoading && !modelListEntry?.models" #empty>
            {{ t('llm.modelListLoading') }}
          </template>
          <template v-else-if="modelListEntry?.models?.length === 0" #empty>
            {{ t('llm.modelListEmpty') }}
          </template>
        </NSelect>
      </SettingRow>
      <SettingRow v-if="isOfficialOpenai" :label="t('llm.openaiServiceTier')" :help="t('llm.openaiServiceTierHelp')">
        <NSelect v-model:value="llmOpenaiServiceTier" :options="openaiServiceTierOptions" />
      </SettingRow>

      <SettingRow
        v-if="builtIn || activeCustomEndpoint"
        :label="t('llm.reasoningEffort')"
        :help="t('llm.reasoningEffortOptionalSub')"
      >
        <template #status>
          <div class="reasoning-preview" :class="{ warns: reasoningPreviewWarns }">
            {{ reasoningPreviewText }}
            <code v-if="reasoningPreview?.fields">{{ reasoningPreview.fields }}</code>
          </div>
        </template>
        <NSelect
          v-model:value="activeReasoningEffort"
          :options="activeReasoningEffortOptions"
        />
      </SettingRow>

      <SettingRow
        v-if="isCustom && activeCustomEndpoint"
        stacked
        :label="t('llm.extraBody')"
        :help="t('llm.extraBodySub')"
      >
        <template #status>
          <div v-if="llmCustomExtraBodyError" class="is-error">{{ llmCustomExtraBodyError }}</div>
        </template>
        <NInput
          v-model:value="llmCustomExtraBody"
          type="textarea"
          :rows="3"
          :status="llmCustomExtraBodyError ? 'error' : undefined"
          :placeholder="t('llm.extraBodyPlaceholder')"
          class="mono"
        />
      </SettingRow>


    </SettingsSection>

    <SettingsSection :title="t('llm.prompts')" :help="t('llm.promptHint')">
      <template #extra>
        <NButton size="small" quaternary @click="resetPrompt">{{ t('llm.resetCurrentTab') }}</NButton>
      </template>
      <NTabs v-model:value="activePromptTab" type="line" animated class="prompt-tabs">
        <NTabPane name="assistant" :tab="t('llm.assistantPrompt')">
          <NInput
            v-model:value="llmPromptTemplate"
            type="textarea"
            :rows="12"
            :placeholder="t('llm.assistantPromptPlaceholder')"
          />
        </NTabPane>
        <NTabPane name="translation" :tab="t('llm.translatePrompt')">
          <NInput
            v-model:value="translationPromptTemplate"
            type="textarea"
            :rows="12"
            :placeholder="t('llm.translatePromptPlaceholder')"
          />
        </NTabPane>
      </NTabs>
    </SettingsSection>
  </div>
</template>

<style scoped>
:global(.n-base-select-menu.llm-model-menu .n-base-select-option .n-base-select-option__content) {
  white-space: normal;
  overflow-wrap: anywhere;
}

.reasoning-preview {
  user-select: text;
}

.reasoning-preview code {
  font-family: var(--font-mono);
  word-break: break-all;
}

.reasoning-preview.warns {
  color: color-mix(in srgb, var(--color-warning) 72%, var(--color-text-secondary));
}

.mono :deep(textarea) {
  font-family: var(--font-mono);
  font-size: var(--font-xs);
}

.mono-inline {
  font-family: var(--font-mono);
  font-size: var(--font-xs);
}

.prompt-tabs {
  margin-bottom: var(--spacing-lg);
}
</style>
