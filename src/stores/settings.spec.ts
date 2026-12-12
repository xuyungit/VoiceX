import { createPinia, disposePinia } from 'pinia'
import { createServer, type ViteDevServer } from 'vite'
import llmModels from '../shared/llmModels.json'
import asrModels from '../shared/asrModels.json'
import { useSetting, useSettingsStore } from './settings'
import { buildReasoningEffortOptions, llmProviderLabel, LLM_PROVIDER_FIELDS, selectedLlmLabel } from '../utils/llmOptions'
import { asrProviderLabel, buildAsrProviderOptions } from '../utils/providerOptions'

export function checkSettingBinding() {
  const pinia = createPinia()
  try {
    const store = useSettingsStore(pinia)
    const language = useSetting('openaiAsrLanguage')
    const prompt = useSetting('openaiAsrPrompt')
    store.updateSetting('openaiAsrLanguage', 'zh')
    if (language.value !== 'zh') throw new Error('Binding missed a store update')

    const writes: string[] = []
    store.$onAction(({ name, args }) => {
      if (name === 'updateSetting') writes.push(args[0])
    })
    prompt.value = '  draft  '
    if (writes.join() !== 'openaiAsrPrompt' || store.settings.openaiAsrPrompt !== '  draft  ' || language.value !== 'zh') {
      throw new Error('A binding must pass the unmodified value to its own setting exactly once')
    }
  } finally {
    disposePinia(pinia)
  }
}

export function checkOverviewProviderLabels() {
  const pinia = createPinia()
  try {
    const { settings } = useSettingsStore(pinia)
    const t = (key: string) => key
    const label = () => llmProviderLabel(settings, t, 'short')
    settings.llmProviderType = 'deepseek'
    if (label() !== 'DeepSeek' || asrProviderLabel('deepseek', t, 'short') !== 'DeepSeek') {
      throw new Error('Overview must display the DeepSeek brand for both services')
    }
    settings.llmProviderType = 'custom'
    settings.llmActiveCustomEndpointId = 'work'
    settings.llmCustomEndpoints = [{
      id: 'work', name: '  Team  ', apiKey: 'secret', baseUrl: 'https://private.invalid',
      model: 'test-model', apiMode: 'responses', reasoningEffort: '', extraBody: ''
    }]
    if (label() !== 'Team') throw new Error('Overview should show only the configured name')
    settings.llmCustomEndpoints[0].name = ''
    if (label() !== 'llm.customEndpointUnnamed') throw new Error('Never substitute the endpoint URL')
    settings.llmCustomEndpoints = []
    if (label() !== 'llm.providerCustom') throw new Error('Deleted endpoints must not leave a stale name')
  } finally {
    disposePinia(pinia)
  }
}

export function checkReadingModelLabel() {
  const pinia = createPinia()
  try {
    const { settings } = useSettingsStore(pinia)
    const label = (key: string) => selectedLlmLabel(name => name, settings, key)
    settings.llmVolcengineModel = 'volcengine-private'
    settings.llmOpenaiModel = 'openai-private'
    settings.llmQwenModel = 'qwen-private'
    settings.llmDeepseekModel = 'deepseek-private'
    settings.llmGeminiModel = 'gemini-private'
    settings.llmAnthropicModel = 'anthropic-private'
    for (const [provider, fields] of Object.entries(LLM_PROVIDER_FIELDS)) {
      if ((fields.baseUrl === null) !== (provider === 'gemini')) throw new Error('Only Gemini has a fixed URL')
      if (!label(provider).endsWith(' · ' + provider + '-private')) throw new Error('Incorrect model for ' + provider)
    }
    settings.llmProviderType = 'qwen'
    if (label('follow') !== label('qwen')) throw new Error('Reading should follow the selected provider')
    settings.llmCustomEndpoints = [{
      id: 'local', name: 'Local', model: 'test-model', apiMode: 'chat_completions',
      apiKey: 'secret', baseUrl: '', reasoningEffort: '', extraBody: ''
    }]
    if (label('custom:local') !== 'Local · test-model' || label('custom:deleted') !== '') {
      throw new Error('A named endpoint should display only its name and model')
    }
  } finally {
    disposePinia(pinia)
  }
}

export function checkSettingsDefaults() {
  const pinia = createPinia()
  try {
    const { settings } = useSettingsStore(pinia)
    if (settings.ttsSummaryEnabled || settings.ttsSummaryHotkeyConfig !== null ||
      settings.ttsSummaryMaxChars !== 32000 || settings.ttsSummaryDetail !== 'standard' ||
      settings.ttsSummaryPromptTemplate !== null) {
      throw new Error('Summary reading should be opt-in, unbound, and use the built-in standard prompt')
    }
    if (settings.ttsProviderType !== 'system') {
      throw new Error('Read aloud must default to the system voice on macOS')
    }
    if (settings.volcTtsModel !== 'doubao-seed-tts-3.0') {
      throw new Error('Volcengine must default to Seed-TTS 3.0')
    }
    if (settings.llmVolcengineModel !== llmModels.volcengineDefaultModel) {
      throw new Error('The settings UI must use the shared Doubao default')
    }
    if (settings.llmOpenaiModel !== llmModels.openaiDefaultModel) {
      throw new Error('The settings UI must use the shared OpenAI default')
    }
    if (settings.llmQwenModel !== llmModels.qwenDefaultModel || settings.llmQwenModel !== 'qwen4-35b-a3b') {
      throw new Error('The settings UI must use the shared Qwen default')
    }
    if (settings.llmDeepseekBaseUrl !== llmModels.deepseekBaseUrl || settings.llmDeepseekModel !== llmModels.deepseekDefaultModel || settings.llmDeepseekApiKey !== '') {
      throw new Error('DeepSeek must have independent credentials and the shared official defaults')
    }
    if (settings.llmGeminiBaseUrl !== llmModels.geminiBaseUrl || settings.llmGeminiModel !== llmModels.geminiDefaultModel || settings.llmGeminiReasoningEffort !== null) {
      throw new Error('Gemini must use the shared official defaults and auto-lowest reasoning by default')
    }
    if (settings.geminiLiveModel !== asrModels.defaults.geminiLive) {
      throw new Error('The settings UI must use the shared Gemini Live default')
    }
    if (
      settings.qwenAsrRecognitionMode !== 'realtime' ||
      settings.qwenAsrModel !== 'qwen-audio-3.1-asr-flash-message' ||
      settings.qwenAsrPostRecordingRefine
    ) {
      throw new Error('Qwen must default to realtime with the 3.1 Message model and refinement off')
    }
    if (
      settings.elevenlabsRealtimeModel !== asrModels.defaults.elevenlabsRealtime ||
      settings.elevenlabsBatchModel !== asrModels.defaults.elevenlabsBatch
    ) {
      throw new Error('The settings UI must use the shared ElevenLabs defaults')
    }
    if (settings.geminiRecognitionMode !== 'batch' || settings.geminiPostRecordingRefine !== 'off') {
      throw new Error('Gemini defaults must preserve batch mode and disable refinement')
    }
  } finally {
    disposePinia(pinia)
  }
}

export function checkProviderOptions() {
  const t = (key: string) => key
  const effortOptions = buildReasoningEffortOptions(t, ['low', 'medium', 'high'])
  if (effortOptions[0].value !== '' || effortOptions[1].value !== 'server_default' || effortOptions.length !== 5) {
    throw new Error('Reasoning effort options must begin with auto-lowest and server_default')
  }
  const asrOptions = buildAsrProviderOptions(t)
  if (asrOptions.filter(option => option.value === 'gemini').length !== 1 || asrOptions.some(option => String(option.value) === 'gemini-live')) {
    throw new Error('Gemini must appear once in the shared ASR provider list')
  }
}

export async function checkWindowsTtsDefault(server: ViteDevServer) {
  // The platform is detected at module load, so give Windows a fresh module graph.
  const windows = await createServer(server.config.inlineConfig)
  const originalNavigator = Object.getOwnPropertyDescriptor(globalThis, 'navigator')!
  const pinia = createPinia()
  try {
    Object.defineProperty(globalThis, 'navigator', {
      configurable: true,
      value: { platform: 'Win32', userAgent: 'Win32' }
    })
    const { useSettingsStore: useWindowsSettings } =
      (await windows.ssrLoadModule('/src/stores/settings.ts')) as typeof import('./settings')
    if (useWindowsSettings(pinia).settings.ttsProviderType !== 'edge') {
      throw new Error('Read aloud must default to Edge on Windows')
    }
  } finally {
    disposePinia(pinia)
    Object.defineProperty(globalThis, 'navigator', originalNavigator)
    await windows.close()
  }
}
