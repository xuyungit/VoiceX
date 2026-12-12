import { ASR_MODELS, ASR_MODEL_DEFAULTS, buildModelOptions, findAsrModel, findRetiredAsrModel, modelSelectionError, openAiModelForMode } from './asrModels'
import { isQwenAudioBatchModel, isQwenAudioMessageModel, isQwenAudioRealtimeModel, resolveQwenAsrConnection } from './qwenAsrSettings'

function assert(condition: unknown, message: string): asserts condition {
  if (!condition) throw new Error(message)
}

const t = (key: string) => key

export function checkOpenAiModelModes() {
  const live = ASR_MODEL_DEFAULTS.openaiRealtime
  const batch = ASR_MODEL_DEFAULTS.openai
  assert(openAiModelForMode(batch, 'realtime') === live, 'Switching to realtime should select live partials')
  assert(openAiModelForMode(live, 'batch') === batch, 'Switching to batch must replace a realtime-only model')
  assert(openAiModelForMode('gpt-4o-transcribe', 'batch') === 'gpt-4o-transcribe', 'Keep compatible saved models')
  assert(openAiModelForMode('my-deployment', 'realtime') === 'my-deployment', 'Keep custom deployment IDs')
  assert(!buildModelOptions('openai', 'batch', '', t).some(option => option.value === live), 'Batch choices exclude realtime-only models')
  assert(buildModelOptions('openai', 'realtime', '', t).some(option => option.value === batch && !option.disabled), 'Committed-turn model remains available in realtime mode')
  assert(findAsrModel('openai', live)?.delay === true && !findAsrModel('openai', batch)?.delay, 'Delay only applies to live model')
}

export function checkAsrModelLookupPriority() {
  const dated = 'fun-asr-realtime-2026-02-28'
  assert(findAsrModel('funasr', dated)?.id === dated, 'Exact model wins over shorter prefixes')
  assert(findAsrModel('funasr', '  ' + dated + '-preview  ')?.id === dated, 'Longest prefix wins for snapshots')
  assert(findAsrModel('gemini', 'gemini-3.5-transcribe-live')?.provider === 'gemini-live', 'Cross-mode IDs keep their identity')
  assert(!findAsrModel('custom', dated), 'A deployment on another provider is not a preset')
  assert(!findAsrModel('funasr', 'fun-asrX'), 'Prefixes require a hyphen boundary')
}

export function checkAsrModelPresets() {
  for (const [provider, id, mode] of [
    ['gemini-live', ASR_MODEL_DEFAULTS.geminiLive, 'realtime'],
    ['gemini-live', 'gemini-transcribe-live-1', 'realtime'],
    ['gemini', 'gemini-transcribe-1', 'batch'],
    ['gemini-live', 'gemini-3.8-live', 'realtime'],
    ['openai', 'whisper-1', 'batch'],
    ['soniox', ASR_MODEL_DEFAULTS.soniox, 'realtime'],
    ['soniox', 'stt-rt-v5', 'realtime'],
    ['elevenlabs', ASR_MODEL_DEFAULTS.elevenlabsRealtime, 'realtime'],
    ['elevenlabs', 'scribe_v2_realtime', 'realtime'],
    ['elevenlabs', ASR_MODEL_DEFAULTS.elevenlabsBatch, 'batch'],
    ['elevenlabs', 'scribe_v2', 'batch'],
    ['tencent', ASR_MODEL_DEFAULTS.tencent, 'realtime'],
    ['tencent', '16k_zh_en_2.0', 'realtime']
  ] as const) {
    const option = buildModelOptions(provider, mode, '', t).find(candidate => candidate.value === id)
    assert(option && !option.disabled, `Missing selectable preset: ${provider}/${id} (${mode})`)
  }
  const gemini31 = buildModelOptions('gemini', 'batch', '', t).find(option => option.value === 'gemini-3.1-flash-lite')
  assert(gemini31 && !gemini31.disabled && gemini31.label.includes('asr.modelGemini31EarliestShutdown'), 'Gemini 3.1 Flash-Lite remains usable with its future shutdown notice')

  const gemini4 = buildModelOptions('gemini-live', 'realtime', '', t).find(option => option.value === 'gemini-4-live')
  assert(gemini4 && !gemini4.disabled && gemini4.label.includes('asr.modelGemini4LiveCandidate'), 'Gemini 4 Live is selectable with its dictation warning')
  assert(ASR_MODEL_DEFAULTS.geminiLive === 'gemini-3.5-transcribe-live', 'Gemini realtime defaults to dedicated transcription')
  assert(modelSelectionError('gemini', 'gemini-transcribe-live-1', 'batch'), 'Live Transcribe 1 cannot be a batch or refinement model')
  assert(modelSelectionError('gemini-live', 'gemini-transcribe-1', 'realtime'), 'Transcribe 1 is batch only')
  assert(modelSelectionError('gemini', 'gemini-4-live', 'batch'), 'Gemini 4 Live is realtime only')
  assert(modelSelectionError('gemini-live', 'gemini-4-live-translate', 'realtime'), 'Live Translate has a separate protocol')
}

export function checkQwenMessageRealtimePreset() {
  const model = 'qwen-audio-3.1-asr-flash-message'
  const option = buildModelOptions('qwen', 'realtime', '', t).find(option => option.value === model)
  assert(option && !option.disabled && option.label === model, 'Message must be selectable and display only its model ID')
  assert(modelSelectionError('qwen', model, 'batch'), 'Message is not a batch model')
  assert(isQwenAudioMessageModel(model), 'Message has its own recognition settings')
  assert(isQwenAudioMessageModel(model + '-snapshot'), 'Message snapshots use the same protocol')
  assert(!isQwenAudioRealtimeModel(model + 'custom'), 'Similar deployment names do not use Message')
  const connection = resolveQwenAsrConnection({
    recognitionMode: 'realtime',
    model,
    batchModel: '',
    postRecordingRefine: false,
    endpoint: 'wss://dashscope-intl.aliyuncs.com/api-ws/v1/realtime',
    workspaceId: 'llm-test',
  })
  assert(connection.error === null && connection.endpoints[0]?.url === 'wss://llm-test.ap-southeast-1.maas.aliyuncs.com/api-ws/v1/inference', 'Message uses the workspace inference endpoint')
}

export function checkQwenAudioProtocols() {
  for (const { provider, id, modes } of ASR_MODELS) {
    const audio = provider === 'qwen' && id.startsWith('qwen-audio-')
    assert(isQwenAudioRealtimeModel(id) === (audio && modes.includes('realtime')), `Wrong realtime protocol for ${id}`)
    assert(isQwenAudioBatchModel(id) === (audio && modes.includes('batch')), `Wrong batch protocol for ${id}`)
  }
}

export function checkQwenEndpointPreview() {
  const host = 'saved.cn-beijing.maas.aliyuncs.com'
  const settings = {
    recognitionMode: 'realtime' as const, postRecordingRefine: true, workspaceId: 'other',
    model: 'qwen-audio-3.1-asr-flash-streaming', batchModel: 'qwen-audio-3.1-asr-flash',
  }
  for (const port of [':443', ':8443']) {
    const endpoint = `wss://${host}${port}/api-ws/v1/inference`
    const result = resolveQwenAsrConnection({ ...settings, endpoint })
    const target = port === ':443' ? host : host + port
    assert(result.workspaceEmbedded && !result.error, 'A full workspace URL takes precedence')
    assert(result.endpoints[0]?.url === `wss://${target}/api-ws/v1/inference`, 'Keep the realtime workspace')
    assert(result.endpoints[1]?.url === `https://${target}/api/v1/services/aigc/multimodal-generation/generation`, 'Refinement uses the same workspace')
  }
  const endpoint = 'ws://localhost:8998?lang=zh'
  const { endpoints } = resolveQwenAsrConnection({ ...settings, model: 'private', batchModel: 'private', endpoint })
  assert(endpoints[0]?.url === endpoint + '&model=private', 'Keep realtime query parameters')
  assert(endpoints[1]?.url === 'http://localhost:8998/compatible-mode/v1/chat/completions', 'Use only the host and port for batch')
}

export function checkSavedAsrModels() {
  const retired = 'gemini-3.1-flash-lite-preview'
  const deployment = `${retired}-my-deployment`
  assert(!buildModelOptions('gemini', 'batch', '', t).some(option => option.value === retired), 'Retired models must be left out of presets')
  const saved = buildModelOptions('gemini', 'batch', retired, t).find(option => option.value === retired)
  assert(saved?.disabled && saved.label.includes('asr.modelStatus_retired'), 'Saved retired value must remain visible and disabled')
  assert(modelSelectionError('gemini', ` ${retired} `, 'batch'), 'Retired models must fail validation even with whitespace')
  assert(!modelSelectionError('custom', retired, 'batch'), 'Retirement must be scoped to the provider')
  const custom = buildModelOptions('gemini', 'batch', deployment, t).find(option => option.value === deployment)
  assert(custom && !custom.disabled && custom.label.includes('asr.modelCustom'), 'A saved custom deployment with a similar ID must remain selectable')

  const filetrans = 'qwen3-asr-flash-filetrans-2025-11-17'
  assert(findRetiredAsrModel('qwen', filetrans)?.note === 'modelRetiredFiletransNote', 'Unsupported asynchronous migration must explain its limitation')
}
