import { ASR_MODELS, type ModelMode } from './asrModels'

export const QWEN_ASR_REGIONS = [
  { value: 'beijing', labelKey: 'asr.qwenEndpointBeijing', host: 'dashscope.aliyuncs.com' },
  { value: 'singapore', labelKey: 'asr.qwenEndpointSingapore', host: 'dashscope-intl.aliyuncs.com' },
] as const

export type QwenAsrRegion = typeof QWEN_ASR_REGIONS[number]['value']

// Match the native protocol selection, including the stricter snapshot
// boundary for Message and the shared prefix of the batch siblings.
const audioModels = ASR_MODELS.filter(entry => entry.qwenAudio)
function qwenAudioProtocol(model: string) {
  const id = model.trim()
  return audioModels.find(entry => {
    if (!id.startsWith(entry.id)) return false
    if (entry.qwenAudio === 'message') return id === entry.id || id.startsWith(entry.id + '-')
    return entry.qwenAudio !== 'batch' || !/streaming|filetrans|message/.test(id)
  })?.qwenAudio
}

export function isQwenAudioRealtimeModel(model: string) {
  const protocol = qwenAudioProtocol(model)
  return protocol === 'message' || protocol === 'streaming'
}
export const isQwenAudioMessageModel = (model: string) => qwenAudioProtocol(model) === 'message'
export const isQwenAudioBatchModel = (model: string) => qwenAudioProtocol(model) === 'batch'

export function qwenAsrRegionFromEndpoint(endpoint: string): QwenAsrRegion | 'custom' {
  return QWEN_ASR_REGIONS.find(region => ['realtime', 'inference'].some(path =>
    endpoint.trim() === `wss://${region.host}/api-ws/v1/${path}`
  ))?.value ?? 'custom'
}

export function qwenAsrPresetEndpoint(region: QwenAsrRegion, model: string) {
  const host = QWEN_ASR_REGIONS.find(entry => entry.value === region)!.host
  const path = isQwenAudioRealtimeModel(model) ? 'inference' : 'realtime'
  return `wss://${host}/api-ws/v1/${path}`
}

interface QwenAsrConnectionSettings {
  recognitionMode: ModelMode
  model: string
  batchModel: string
  postRecordingRefine: boolean
  endpoint: string
  workspaceId: string
}

export function resolveQwenAsrConnection(settings: QwenAsrConnectionSettings) {
  const realtime = settings.recognitionMode === 'realtime'
  const batch = settings.recognitionMode === 'batch' || (realtime && settings.postRecordingRefine)
  const audioRealtime = realtime && isQwenAudioRealtimeModel(settings.model)
  const audioBatch = batch && isQwenAudioBatchModel(settings.batchModel)
  const needsWorkspace = audioRealtime || audioBatch
  const endpoints: { mode: ModelMode; url: string }[] = []
  let parsed: URL
  try {
    parsed = new URL(settings.endpoint.trim())
  } catch {
    return { needsWorkspace, workspaceEmbedded: false, endpoints, error: 'endpoint' as const }
  }
  const workspaceEmbedded = parsed.hostname.endsWith('.maas.aliyuncs.com')
  if (!(realtime ? ['ws:', 'wss:'] : ['ws:', 'wss:', 'http:', 'https:']).includes(parsed.protocol)) {
    return { needsWorkspace, workspaceEmbedded, endpoints, error: 'endpoint' as const }
  }
  const workspaceId = settings.workspaceId.trim()
  const error = needsWorkspace && !workspaceEmbedded
    ? !workspaceId ? 'workspaceRequired' as const
      : !/^[a-zA-Z0-9-]+$/.test(workspaceId) ? 'workspaceInvalid' as const : null
    : null
  // The backend resolves Qwen-Audio workspace hosts from the selected region.
  // A full workspace endpoint takes precedence over a separately stored ID.
  const workspaceHost = workspaceEmbedded ? parsed.host : error ? null
    : `${workspaceId}.${parsed.hostname === 'dashscope-intl.aliyuncs.com' || parsed.hostname.includes('ap-southeast-1')
      ? 'ap-southeast-1' : 'cn-beijing'}.maas.aliyuncs.com`
  if (realtime && (!audioRealtime || workspaceHost)) {
    const base = settings.endpoint.trim().replace('/api-ws/v1/inference', '/api-ws/v1/realtime')
    endpoints.push({ mode: 'realtime', url: audioRealtime
      ? `${parsed.protocol}//${workspaceHost}/api-ws/v1/inference`
      : `${base}${base.includes('?') ? '&' : '?'}model=${encodeURIComponent(settings.model)}` })
  }
  if (batch && (!audioBatch || workspaceHost)) {
    const scheme = ['http:', 'ws:'].includes(parsed.protocol) ? 'http:' : 'https:'
    endpoints.push({ mode: 'batch', url: audioBatch
      ? `${scheme}//${workspaceHost}/api/v1/services/aigc/multimodal-generation/generation`
      : `${scheme}//${parsed.host}/compatible-mode/v1/chat/completions` })
  }
  return { needsWorkspace, workspaceEmbedded, endpoints, error }
}
