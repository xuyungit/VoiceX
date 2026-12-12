import { createPinia, disposePinia } from 'pinia'
import { useSettingsStore } from '../stores/settings'
import { buildReasoningPreviewSettings, LLM_PROVIDER_FIELDS, LLM_PROVIDER_VALUES } from './llmOptions'

export function checkReasoningPreviewSettings() {
  const pinia = createPinia()
  try {
    const { settings } = useSettingsStore(pinia)
    for (const provider of LLM_PROVIDER_VALUES) {
      if (provider === 'custom') continue
      const { baseUrl, model, reasoningEffort } = LLM_PROVIDER_FIELDS[provider]
      settings.llmProviderType = provider
      settings[reasoningEffort] = 'server_default'
      const preview = buildReasoningPreviewSettings(settings)
      if (preview.llmProviderType !== provider || preview[model] !== settings[model] ||
          preview[reasoningEffort] !== 'server_default' || (baseUrl && preview[baseUrl] !== settings[baseUrl]) ||
          Object.keys(preview).length !== (baseUrl ? 4 : 3)) {
        throw new Error(`Preview must contain only the active reasoning inputs for ${provider}`)
      }
    }

    settings.llmProviderType = 'custom'
    settings.llmCustomEndpoints = ['a', 'b'].map(id => ({
      id, name: 'private', apiKey: 'private', extraBody: '{"key":"private"}',
      baseUrl: `https://${id}.invalid`, model: id, apiMode: 'responses', reasoningEffort: 'low'
    }))
    settings.llmActiveCustomEndpointId = 'b'
    const preview = buildReasoningPreviewSettings(settings)
    settings.llmCustomEndpoints[1].model = 'changed'
    const endpoint = preview.llmCustomEndpoints?.[0]
    if (preview.llmCustomEndpoints?.length !== 1 || endpoint?.id !== 'b' || endpoint.model !== 'b' ||
        endpoint.baseUrl !== 'https://b.invalid' || endpoint.apiMode !== 'responses' ||
        endpoint.reasoningEffort !== 'low' || JSON.stringify(preview).includes('private')) {
      throw new Error('Preview must snapshot only the selected endpoint without credentials or extra fields')
    }
    settings.llmActiveCustomEndpointId = 'deleted'
    if (buildReasoningPreviewSettings(settings).llmActiveCustomEndpointId !== 'a') {
      throw new Error('Preview must match the first remaining endpoint if the selection is gone')
    }
  } finally {
    disposePinia(pinia)
  }
}
