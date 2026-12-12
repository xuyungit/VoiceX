import type { AppSettings, CustomLlmEndpoint } from '../stores/settings'
import llmModels from '../shared/llmModels.json'

type ProviderOption<T extends string> = {
  label: string
  value: T
  disabled?: boolean
}

type ProviderGroupOption = {
  type: 'group'
  label: string
  key: string
  children: Array<ProviderOption<string>>
}

export type ProviderSelectOption = ProviderOption<string> | ProviderGroupOption

type Translate = (key: string) => string

const BUILTIN_PROVIDER_LABEL_KEYS = [
  { key: 'llm.providerVolcengine', value: 'volcengine', short: 'Volcengine' },
  { key: 'llm.providerOpenAI', value: 'openai', short: 'OpenAI' },
  { key: 'llm.providerQwen', value: 'qwen', short: 'Qwen' },
  { key: 'llm.providerDeepSeek', value: 'deepseek', short: 'DeepSeek' },
  { key: 'llm.providerGemini', value: 'gemini', short: 'Google Gemini' },
  { key: 'llm.providerAnthropic', value: 'anthropic', short: 'Anthropic' }
] as const

export const LLM_PROVIDER_VALUES = [...BUILTIN_PROVIDER_LABEL_KEYS.map(item => item.value), 'custom'] as const
export type LlmProviderValue = typeof LLM_PROVIDER_VALUES[number]

function providerFields<P extends string>(prefix: P, apiKeyPlaceholder = '') {
  return {
    baseUrl: `${prefix}BaseUrl`,
    apiKey: `${prefix}ApiKey`,
    model: `${prefix}Model`,
    reasoningEffort: `${prefix}ReasoningEffort`,
    apiKeyPlaceholder
  } as const
}

export const LLM_PROVIDER_FIELDS = {
  volcengine: providerFields('llmVolcengine'),
  openai: providerFields('llmOpenai', 'sk-...'),
  qwen: providerFields('llmQwen', 'sk-...'),
  deepseek: providerFields('llmDeepseek', 'sk-...'),
  // The built-in Gemini service always uses the official endpoint.
  gemini: { ...providerFields('llmGemini'), baseUrl: null },
  anthropic: providerFields('llmAnthropic', 'sk-ant-...')
} as const satisfies Record<Exclude<LlmProviderValue, 'custom'>, {
  baseUrl: keyof AppSettings | null
  apiKey: keyof AppSettings
  model: keyof AppSettings
  reasoningEffort: keyof AppSettings
}>

export const LLM_API_MODE_VALUES = ['chat_completions', 'responses', 'gemini'] as const
export type LlmApiModeValue = typeof LLM_API_MODE_VALUES[number]

export type OpenAiServiceTier = 'default' | 'fast'

export const REASONING_EFFORT_LABEL_KEYS: Record<string, string> = {
  none: 'llm.reasoningNone',
  minimal: 'llm.reasoningMinimal',
  low: 'llm.low',
  medium: 'llm.medium',
  high: 'llm.high',
  xhigh: 'llm.xhigh'
}

export function buildReasoningEffortOptions(
  t: Translate,
  supportedEfforts: readonly string[]
): Array<ProviderOption<string>> {
  const options: Array<ProviderOption<string>> = [
    { label: t('llm.reasoningLowest'), value: '' },
    { label: t('llm.reasoningServerDefault'), value: 'server_default' }
  ]
  for (const effort of supportedEfforts) {
    const key = REASONING_EFFORT_LABEL_KEYS[effort]
    options.push({
      label: key ? t(key) : effort,
      value: effort
    })
  }
  return options
}

export function isOfficialOpenAiBaseUrl(baseUrl: string): boolean {
  const url = baseUrl.trim().replace(/\/+$/, '')
  return url === llmModels.openaiBaseUrl || llmModels.openaiRegionalBaseUrls.includes(url)
}

// Dropdown value prefix for a specific named custom endpoint, e.g. `custom:<id>`.
export const CUSTOM_ENDPOINT_PREFIX = 'custom:'
// Sentinel dropdown value for the "add a new custom endpoint" action.
export const ADD_CUSTOM_ENDPOINT_VALUE = '__add_custom_endpoint__'

const LLM_API_MODE_LABEL_KEYS: Array<{ key: string; value: LlmApiModeValue }> = [
  { key: 'llm.apiModeChatCompletions', value: 'chat_completions' },
  { key: 'llm.apiModeResponses', value: 'responses' },
  { key: 'llm.apiModeGemini', value: 'gemini' }
]

export function activeLlmEndpoint(endpoints: CustomLlmEndpoint[], activeId: string): CustomLlmEndpoint | null {
  return endpoints.find(endpoint => endpoint.id === activeId) ?? endpoints[0] ?? null
}

// preview_llm_reasoning accepts a partial AppSettings via serde defaults.
// Read only the active fields so unrelated settings never trigger a preview.
export function buildReasoningPreviewSettings(settings: AppSettings): Partial<AppSettings> {
  const { llmProviderType } = settings
  const preview: Partial<AppSettings> = { llmProviderType }
  if (llmProviderType !== 'custom') {
    const { baseUrl, model, reasoningEffort } = LLM_PROVIDER_FIELDS[llmProviderType]
    if (baseUrl) preview[baseUrl] = settings[baseUrl]
    preview[model] = settings[model]
    preview[reasoningEffort] = settings[reasoningEffort]
    return preview
  }

  const endpoint = activeLlmEndpoint(settings.llmCustomEndpoints, settings.llmActiveCustomEndpointId)
  if (endpoint) {
    const { id, baseUrl, model, apiMode, reasoningEffort } = endpoint
    preview.llmActiveCustomEndpointId = id
    // Keep the endpoint wire shape without forwarding the key or extra body.
    preview.llmCustomEndpoints = [{ id, baseUrl, model, apiMode, reasoningEffort, name: '', apiKey: '', extraBody: '' }]
  }
  return preview
}

function endpointLabel(endpoint: Pick<CustomLlmEndpoint, 'name'>, t: Translate) {
  return endpoint.name.trim() || t('llm.customEndpointUnnamed')
}

export function llmProviderLabel(
  settings: Pick<AppSettings, 'llmProviderType' | 'llmCustomEndpoints' | 'llmActiveCustomEndpointId'>,
  t: Translate,
  format: 'full' | 'short' = 'full'
): string {
  if (settings.llmProviderType === 'custom') {
    const endpoint = activeLlmEndpoint(settings.llmCustomEndpoints, settings.llmActiveCustomEndpointId)
    return endpoint ? endpointLabel(endpoint, t) : t('llm.providerCustom')
  }
  const provider = BUILTIN_PROVIDER_LABEL_KEYS.find(item => item.value === settings.llmProviderType)
  if (!provider) return settings.llmProviderType
  return format === 'short' ? provider.short : t(provider.key)
}

/**
 * Build the provider dropdown options: the built-in providers, then a group of
 * named custom OpenAI-compatible endpoints. When `includeAddAction` is true an
 * "add custom endpoint" item is appended to the custom group.
 */
export function buildLlmProviderOptions(
  t: Translate,
  endpoints: CustomLlmEndpoint[] = [],
  options: { includeAddAction?: boolean } = {}
): ProviderSelectOption[] {
  const result: ProviderSelectOption[] = BUILTIN_PROVIDER_LABEL_KEYS.map(({ key, value }) => ({
    label: t(key),
    value
  }))

  const children: Array<ProviderOption<string>> = endpoints.map((endpoint) => ({
    label: endpointLabel(endpoint, t),
    value: `${CUSTOM_ENDPOINT_PREFIX}${endpoint.id}`
  }))

  if (options.includeAddAction) {
    children.push({ label: t('llm.addCustomEndpoint'), value: ADD_CUSTOM_ENDPOINT_VALUE })
  }

  if (children.length > 0) {
    result.push({
      type: 'group',
      label: t('llm.providerCustom'),
      key: 'custom-endpoints',
      children
    })
  }

  return result
}

/** Resolve the dropdown selection key from the persisted provider type + active endpoint id. */
export function providerSelectionKey(
  providerType: LlmProviderValue,
  endpoints: CustomLlmEndpoint[],
  activeEndpointId: string
): string {
  if (providerType !== 'custom') {
    return providerType
  }
  const id = activeLlmEndpoint(endpoints, activeEndpointId)?.id ?? ''
  return `${CUSTOM_ENDPOINT_PREFIX}${id}`
}

/** The model actually used by a selection, including a named endpoint or Follow. */
export function selectedLlmLabel(t: Translate, settings: AppSettings, selection: string): string {
  const key = !selection || selection === 'follow'
    ? providerSelectionKey(settings.llmProviderType, settings.llmCustomEndpoints, settings.llmActiveCustomEndpointId)
    : selection
  const builtin = BUILTIN_PROVIDER_LABEL_KEYS.find(item => item.value === key)
  if (builtin) {
    return [t(builtin.key), settings[LLM_PROVIDER_FIELDS[builtin.value].model]].filter(Boolean).join(' · ')
  }
  const endpoint = settings.llmCustomEndpoints.find(item => CUSTOM_ENDPOINT_PREFIX + item.id === key)
  return endpoint
    ? [endpointLabel(endpoint, t), endpoint.model].filter(Boolean).join(' · ')
    : ''
}

export function buildLlmApiModeOptions(t: Translate): Array<ProviderOption<LlmApiModeValue>> {
  return LLM_API_MODE_LABEL_KEYS.map(({ key, value }) => ({
    label: t(key),
    value
  }))
}
