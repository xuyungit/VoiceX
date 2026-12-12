// Isolated rendering of the real frontend: no native backend or personal history.
import { createServer } from 'vite'
import { readFileSync } from 'node:fs'

const usage = JSON.parse(readFileSync(new URL('./usage-snapshot.json', import.meta.url), 'utf8'))

function installFixture(usage) {
  const params = new URLSearchParams(location.search)
  const platform = params.get('platform')
  if (platform) {
    const windows = platform === 'windows'
    Object.defineProperty(navigator, 'platform', { value: windows ? 'Win32' : 'MacIntel', configurable: true })
    Object.defineProperty(navigator, 'userAgent', { value: windows ? 'Windows NT 10.0' : 'Macintosh', configurable: true })
    Object.defineProperty(navigator, 'userAgentData', { value: { platform: windows ? 'Windows' : 'macOS' }, configurable: true })
  }
  const modelScenario = params.get('local-models')
  const locale = params.get('lang') === 'en' ? 'en-US' : 'zh-CN'
  const english = locale === 'en-US'
  let settings = {
    ...usage.settings,
    enableLlmCorrection: Boolean(usage.settings.enableLlmCorrection),
    syncEnabled: Boolean(usage.settings.syncEnabled),
    uiLanguage: locale,
    uiTheme: params.get('theme') === 'dark' ? 'dark' : 'light',
    ...(location.pathname === '/asr-settings' ? { asrProviderType: modelScenario ? 'qwen-local' : 'soniox' } : {}),
    ...(location.pathname === '/llm-settings' ? {
      llmProviderType: 'openai',
      llmOpenaiBaseUrl: 'https://api.openai.com/v1',
      llmOpenaiApiKey: 'sk-demo-key-placeholder',
      llmOpenaiModel: 'gpt-6-luna',
      enableLlmCorrection: true,
      translationEnabled: true,
      enableLlmHistoryContext: true,
    } : {}),
    ...(modelScenario ? { qwenLocalModel: 'qwen3-asr-0.6b' } : {}),
    sonioxLanguage: 'zh, en',
    ttsProviderType: 'edge',
    edgeTtsVoice: english ? 'en-US-AriaNeural' : 'zh-CN-XiaoxiaoNeural',
    ttsTranslateVoiceOverrides: { edge: 'en-US-AriaNeural' },
  }
  let autostartState = 'enabled'
  const demoDevices = [
    { deviceId: 'demo-mac', deviceName: 'MacBook Pro', platform: 'macos', isLocal: true, lastSyncedAt: '2026-12-09T10:25:00+08:00' },
    { deviceId: 'demo-win', deviceName: 'Windows PC', platform: 'windows', isLocal: false, lastSyncedAt: '2026-12-09T09:42:00+08:00' },
  ]
  const appStatsByRange = {
    today: [
      { platform: 'macos', appKey: 'com.microsoft.VSCode', appName: 'Visual Studio Code', usageCount: 28, totalCharacters: 2640, totalDurationMs: 742000, llmCount: 24, lastUsedAt: '2026-12-09T10:24:00+08:00' },
      { platform: 'macos', appKey: 'com.google.Chrome', appName: 'Google Chrome', usageCount: 16, totalCharacters: 1480, totalDurationMs: 421000, llmCount: 13, lastUsedAt: '2026-12-09T10:12:00+08:00' },
      { platform: 'macos', appKey: 'com.tinyspeck.slackmacgap', appName: 'Slack', usageCount: 11, totalCharacters: 890, totalDurationMs: 256000, llmCount: 9, lastUsedAt: '2026-12-09T09:50:00+08:00' },
      { platform: 'macos', appKey: 'com.apple.Notes', appName: 'Notes', usageCount: 7, totalCharacters: 620, totalDurationMs: 184000, llmCount: 6, lastUsedAt: '2026-12-09T09:18:00+08:00' },
    ],
    week: [
      { platform: 'macos', appKey: 'com.microsoft.VSCode', appName: 'Visual Studio Code', usageCount: 184, totalCharacters: 18240, totalDurationMs: 5120000, llmCount: 158, lastUsedAt: '2026-12-09T10:24:00+08:00' },
      { platform: 'macos', appKey: 'com.google.Chrome', appName: 'Google Chrome', usageCount: 112, totalCharacters: 10960, totalDurationMs: 3180000, llmCount: 94, lastUsedAt: '2026-12-09T10:12:00+08:00' },
      { platform: 'macos', appKey: 'com.tinyspeck.slackmacgap', appName: 'Slack', usageCount: 86, totalCharacters: 7420, totalDurationMs: 2210000, llmCount: 71, lastUsedAt: '2026-12-09T09:50:00+08:00' },
      { platform: 'macos', appKey: 'com.apple.Notes', appName: 'Notes', usageCount: 54, totalCharacters: 5180, totalDurationMs: 1540000, llmCount: 46, lastUsedAt: '2026-12-09T09:18:00+08:00' },
      { platform: 'macos', appKey: 'com.apple.Terminal', appName: 'Terminal', usageCount: 39, totalCharacters: 2860, totalDurationMs: 910000, llmCount: 28, lastUsedAt: '2026-12-08T18:10:00+08:00' },
    ],
    month: [
      { platform: 'macos', appKey: 'com.microsoft.VSCode', appName: 'Visual Studio Code', usageCount: 742, totalCharacters: 73400, totalDurationMs: 20480000, llmCount: 632, lastUsedAt: '2026-12-09T10:24:00+08:00' },
      { platform: 'macos', appKey: 'com.google.Chrome', appName: 'Google Chrome', usageCount: 468, totalCharacters: 45200, totalDurationMs: 13120000, llmCount: 394, lastUsedAt: '2026-12-09T10:12:00+08:00' },
      { platform: 'macos', appKey: 'com.tinyspeck.slackmacgap', appName: 'Slack', usageCount: 356, totalCharacters: 31200, totalDurationMs: 9240000, llmCount: 298, lastUsedAt: '2026-12-09T09:50:00+08:00' },
      { platform: 'macos', appKey: 'com.apple.Notes', appName: 'Notes', usageCount: 214, totalCharacters: 21400, totalDurationMs: 6380000, llmCount: 186, lastUsedAt: '2026-12-09T09:18:00+08:00' },
      { platform: 'macos', appKey: 'com.apple.Terminal', appName: 'Terminal', usageCount: 148, totalCharacters: 11200, totalDurationMs: 3560000, llmCount: 109, lastUsedAt: '2026-12-08T18:10:00+08:00' },
    ],
    all: [
      { platform: 'macos', appKey: 'com.microsoft.VSCode', appName: 'Visual Studio Code', usageCount: 6420, totalCharacters: 468200, totalDurationMs: 136800000, llmCount: 5490, lastUsedAt: '2026-12-09T10:24:00+08:00' },
      { platform: 'macos', appKey: 'com.google.Chrome', appName: 'Google Chrome', usageCount: 4280, totalCharacters: 312400, totalDurationMs: 91200000, llmCount: 3620, lastUsedAt: '2026-12-09T10:12:00+08:00' },
      { platform: 'macos', appKey: 'com.tinyspeck.slackmacgap', appName: 'Slack', usageCount: 3160, totalCharacters: 218600, totalDurationMs: 64800000, llmCount: 2680, lastUsedAt: '2026-12-09T09:50:00+08:00' },
      { platform: 'macos', appKey: 'com.apple.Notes', appName: 'Notes', usageCount: 2410, totalCharacters: 158900, totalDurationMs: 49200000, llmCount: 2040, lastUsedAt: '2026-12-09T09:18:00+08:00' },
      { platform: 'macos', appKey: 'com.apple.Terminal', appName: 'Terminal', usageCount: 1848, totalCharacters: 87588, totalDurationMs: 29118102, llmCount: 1509, lastUsedAt: '2026-12-08T18:10:00+08:00' },
    ],
  }
  // Deterministic 52-week synthetic daily activity matching sustained daily usage.
  const buildDemoDailyActivity = (scope) => {
    const scale = scope === 'local' ? 0.72 : 1
    const days = []
    const end = new Date(Date.UTC(2026, 11, 9))
    const start = new Date(end)
    start.setUTCDate(start.getUTCDate() - 363)
    for (let i = 0; i < 364; i += 1) {
      const d = new Date(start)
      d.setUTCDate(start.getUTCDate() + i)
      const dow = d.getUTCDay()
      const wave = 0.55 + 0.45 * Math.sin(i * 0.19) * Math.cos(i * 0.07)
      const hash = ((i * 73 + 19) % 29) / 29
      const weekend = dow === 0 || dow === 6
      const active = weekend ? hash > 0.42 : hash > 0.08
      const baseCount = active ? Math.round((weekend ? 18 : 48) * (0.35 + 1.15 * wave * (0.4 + 0.6 * hash)) * scale) : 0
      if (baseCount > 0) {
        const chars = Math.round(baseCount * (54 + 34 * hash))
        days.push({
          localDate: d.toISOString().slice(0, 10),
          usageCount: baseCount,
          totalCharacters: chars,
          totalDurationMs: Math.round(chars * 305),
          llmCount: Math.round(baseCount * 0.84),
        })
      }
    }
    return {
      startDate: start.toISOString().slice(0, 10),
      endDate: end.toISOString().slice(0, 10),
      priorCount: Math.round(2400 * scale),
      priorCharacters: Math.round(168000 * scale),
      priorDurationMs: Math.round(51200000 * scale),
      undatedCount: 0,
      undatedCharacters: 0,
      undatedDurationMs: 0,
      days,
    }
  }
  const buildDemoModelStats = (scope) => {
    const s = scope === 'local' ? 0.7 : 1
    return {
      asrModels: [
        { modelName: 'Soniox · stt-rt-v6', usageCount: Math.round(7420 * s), totalCharacters: Math.round(512000 * s), totalDurationMs: Math.round(152000000 * s), aiCorrectionCount: Math.round(6280 * s) },
        { modelName: 'Volcengine · doubao-realtime', usageCount: Math.round(5860 * s), totalCharacters: Math.round(418000 * s), totalDurationMs: Math.round(124000000 * s), aiCorrectionCount: Math.round(4960 * s) },
        { modelName: 'Qwen · qwen-audio-3.1-asr-flash-message', usageCount: Math.round(3120 * s), totalCharacters: Math.round(216000 * s), totalDurationMs: Math.round(64000000 * s), aiCorrectionCount: Math.round(2640 * s) },
        { modelName: 'Local · qwen3-asr-0.6b', usageCount: Math.round(1718 * s), totalCharacters: Math.round(99688 * s), totalDurationMs: Math.round(31118102 * s), aiCorrectionCount: Math.round(1459 * s) },
      ],
      llmModels: [
        { modelName: 'OpenAI · gpt-6-luna', usageCount: Math.round(7840 * s), totalCharacters: Math.round(542000 * s), totalDurationMs: Math.round(161000000 * s), aiCorrectionCount: Math.round(7840 * s) },
        { modelName: 'Gemini · gemini-3.5-flash-lite', usageCount: Math.round(4820 * s), totalCharacters: Math.round(326000 * s), totalDurationMs: Math.round(96800000 * s), aiCorrectionCount: Math.round(4820 * s) },
        { modelName: 'Qwen · qwen3.5-flash', usageCount: Math.round(2679 * s), totalCharacters: Math.round(184000 * s), totalDurationMs: Math.round(54600000 * s), aiCorrectionCount: Math.round(2679 * s) },
      ],
      totalDictations: Math.round(18118 * s),
      unattributedAsrCount: 0,
      unattributedLlmCount: 0,
      noLlmCount: Math.round(2779 * s),
      undatedCount: 0,
    }
  }
  const texts = english ? [
    'The new interface brings dictation, translation, and reading into one workspace.',
    'Please review the release notes and update the screenshots before Friday.',
    'A clear layout helps you focus on your words. Use the global shortcut to start dictating in any app.',
    'Let’s meet tomorrow at three to discuss the next version.',
    'VoiceX supports multiple speech recognition engines and a shared dictionary for technical terms.',
  ] : [
    '新版界面把听写、翻译和朗读整合在同一个工作台里。',
    '请检查这一版的更新说明，并在周五之前更新软件截图。',
    '清晰的界面让你专注于表达。在任意应用里按下全局热键，就可以开始听写。',
    '我们明天下午三点开会，讨论下一个版本的计划。',
    'VoiceX 支持多种语音识别引擎，也可以通过共享词典提高专业术语的识别效果。',
  ]
  const history = texts.map((text, i) => ({
    id: `demo-${i}`, timestamp: `2026-12-0${i < 3 ? 9 : 8}T${['10:24', '09:51', '09:18', '16:32', '14:05'][i]}:00+08:00`,
    text, originalText: i === 1 ? text.replace(english ? 'Friday' : '周五', english ? 'friday' : '周5') : null,
    aiCorrectionApplied: i === 1, llmInvoked: i === 1, mode: 'assistant_raw',
    durationMs: [8200, 6400, 14200, 5100, 12300][i], audioPath: null,
    isFinal: true, errorCode: 0, errorMessage: null, sourceDeviceId: 'demo',
    sourceDeviceName: i === 4 ? 'Windows PC' : 'MacBook Pro',
    asrModelName: 'Soniox · stt-rt-v6', llmModelName: i === 1 ? 'OpenAI · gpt-6-luna' : null,
    editedText: i === 0 ? text + (english ? ' Everything is a shortcut away.' : '常用操作都可以通过快捷键完成。') : null,
    targetAppPlatform: 'macos',
    targetAppKey: ['com.microsoft.VSCode', 'com.google.Chrome', 'com.tinyspeck.slackmacgap', 'com.apple.Notes', 'com.microsoft.VSCode'][i],
    targetAppName: ['Visual Studio Code', 'Google Chrome', 'Slack', 'Notes', 'Visual Studio Code'][i],
  }))
  // Optional search workspace: synthetic long text, hidden matches and older pages.
  if (params.get('history') === 'search') {
    const row = (id, text, extra = {}) => ({
      ...history[0], id, text, editedText: null, originalText: null,
      timestamp: `2026-11-08T10:${String(59 - Number(id)).padStart(2, '0')}:00+08:00`,
      ...extra,
    })
    history.splice(0, history.length,
      row('0', '今天完成了支座返利传感器的标定。', { editedText: '今天完成了支座反力传感器的标定。', originalText: '今天完成了支座返利传感器的标定。' }),
      row('1', 'The bearing reaction calibration is complete.', { mode: 'translate_en_hands_free', originalText: '支座反力标定已完成。' }),
      row('2', 'Calibration is complete. Review the measurements before the next session.', { mode: 'translate_read', originalText: '标定已经完成，请在下次测试前复核支座反力测量结果。' }),
      row('3', '本次现场测量按计划进行。'.repeat(30) + '反力标定结果已记录，下一步进行独立复核。' + '后续记录。'.repeat(30)),
      row('4', '', { errorCode: 1, errorMessage: 'The speech service was temporarily unavailable.' }),
      row('5', 'OPENAI · 50% · a_b · C:\\audio'),
      ...Array.from({ length: 30 }, (_, i) => row(String(i + 6), `项目会议记录 ${i + 1}：整理试验数据，安排下一次测量。`)),
      row('36', '去年完成了旧档反力标定。', { timestamp: '2025-11-08T03:00:00Z' }),
    )
  }
  let nextId = 0
  let historySearchId = 0
  const callbacks = new Map()
  const listeners = new Map()
  const emit = (event, payload) => {
    for (const [id, listener] of listeners) {
      if (listener.event === event) callbacks.get(listener.handler)?.({ event, id, payload })
    }
  }
  // Lets a capture script drive a page through further states.
  window.__fixtureEmit = emit
  const modelStatus = {
    supported: platform !== 'windows' && platform !== 'intel',
    platform: platform === 'windows' ? 'windows' : 'macos', architecture: platform ? 'x86_64' : 'aarch64',
    engineAvailable: platform !== 'windows' && platform !== 'intel' && params.get('engine') !== 'missing', engineVersion: '0.10.1', source: 'modelscope',
    models: ['0.6b', '1.7b'].map((size, index) => ({
      id: 'qwen3-asr-' + size, label: 'Qwen3-ASR ' + size.replace('b', 'B'),
      phase: index ? 'missing' : modelScenario || 'missing', installed: index === 0 && modelScenario === 'ready',
      downloadBytes: index ? 4703041213 : 1880546583,
      downloadedBytes: index === 0 && ['paused', 'downloading', 'error'].includes(modelScenario) ? 754000000 : 0,
      diskBytes: index === 0 ? modelScenario === 'ready' ? 2480394166 : ['paused', 'downloading', 'error'].includes(modelScenario) ? 754000000 : 0 : 0,
      speedBytesPerSecond: modelScenario === 'downloading' ? 12000000 : 0, inUse: false,
      error: modelScenario === 'error' ? 'Connection timed out' : null,
    }))
  }
  window.__fixtureModels = phase => {
    Object.assign(modelStatus.models[0], { phase, installed: phase === 'ready', downloadedBytes: phase === 'ready' ? 0 : 754000000, diskBytes: phase === 'ready' ? 1880546583 : 754000000 })
    emit('local-models:updated', structuredClone(modelStatus))
  }
  window.__TAURI_EVENT_PLUGIN_INTERNALS__ = { unregisterListener() {} }
  window.__TAURI_INTERNALS__ = {
    metadata: { currentWindow: { label: 'main' }, currentWebview: { label: 'main' } },
    transformCallback(callback) { const id = ++nextId; callbacks.set(id, callback); return id },
    unregisterCallback(id) { callbacks.delete(id) },
    async invoke(command, args = {}) {
      switch (command) {
        case 'get_local_model_status': return structuredClone(modelStatus)
        case 'download_local_model': {
          const model = modelStatus.models.find(m => m.id === args.id)
          Object.assign(model, { phase: 'downloading', downloadedBytes: args.restart ? 0 : model.downloadedBytes, error: null })
          modelStatus.source = args.source
          emit('local-models:updated', structuredClone(modelStatus)); return
        }
        case 'pause_local_model_download': {
          modelStatus.models.find(m => m.id === args.id).phase = 'paused'
          emit('local-models:updated', structuredClone(modelStatus)); return
        }
        case 'delete_local_model': {
          const model = modelStatus.models.find(m => m.id === args.id)
          Object.assign(model, { phase: args.partialOnly && model.installed ? 'ready' : 'missing', installed: args.partialOnly && model.installed, downloadedBytes: 0, diskBytes: 0, error: null })
          emit('local-models:updated', structuredClone(modelStatus)); return
        }
        case 'get_settings': {
          const { getDefaultPrompt } = await import('/src/utils/llmPrompts.ts')
          return {
            dictionaryText: '',
            replacementRules: [],
            llmPromptTemplate: getDefaultPrompt('assistant', locale),
            translationPromptTemplate: getDefaultPrompt('translation', locale),
            ttsTranslatePromptTemplate: getDefaultPrompt('ttsTranslate', locale),
            ttsPreprocessPromptTemplate: getDefaultPrompt('ttsPreprocess', locale),
            ...structuredClone(settings),
          }
        }
        // Match Tauri's JSON serialization; Vue's reactive proxy cannot be structured-cloned.
        case 'save_settings': {
          settings = JSON.parse(JSON.stringify(args.settings))
          return {
            dictionaryText: settings.dictionaryText ?? '',
            replacementRules: settings.replacementRules ?? [],
            llmPromptTemplate: settings.llmPromptTemplate ?? '',
            translationPromptTemplate: settings.translationPromptTemplate ?? '',
            ttsTranslatePromptTemplate: settings.ttsTranslatePromptTemplate ?? '',
            ttsPreprocessPromptTemplate: settings.ttsPreprocessPromptTemplate ?? '',
          }
        }
        case 'get_resolved_ui_locale': return locale
        // Every permission granted unless `perm=missing` asks for the
        // first-launch state the Overview setup card and guide are shown in.
        case 'permissions_status': return params.get('perm') === 'missing'
          ? { platform: 'macos', microphone: 'notDetermined', accessibility: 'denied', inputMonitoring: 'denied', hotkeyListenerActive: false }
          : { platform: 'macos', microphone: 'granted', accessibility: 'granted', inputMonitoring: 'granted', hotkeyListenerActive: true }
        case 'permission_guide_info':
          return { kind: params.get('kind') || 'accessibility', appPath: '/Applications/VoiceX.app', isAppBundle: true }
        case 'get_usage_stats': return structuredClone(usage.total)
        case 'get_local_usage_stats': return structuredClone(usage.local)
        case 'get_daily_activity': return buildDemoDailyActivity(args.scope || 'all')
        case 'get_app_usage_stats': {
          const items = structuredClone(appStatsByRange[args.range || 'week'] || appStatsByRange.week)
          if (args.scope === 'local') {
            for (const item of items) {
              item.usageCount = Math.round(item.usageCount * 0.72)
              item.totalCharacters = Math.round(item.totalCharacters * 0.72)
              item.totalDurationMs = Math.round(item.totalDurationMs * 0.72)
              item.llmCount = Math.round(item.llmCount * 0.72)
            }
          }
          return items
        }
        case 'get_model_usage_stats': return buildDemoModelStats(args.scope || 'all')
        case 'get_overview_devices': return structuredClone(demoDevices)
        case 'get_app_icons': return {}
        case 'autostart_status': return autostartState
        case 'autostart_set': autostartState = args.enabled ? 'enabled' : 'disabled'; return autostartState
        case 'autostart_open_settings': return
        case 'sync_v2_get_status': return {
          configured: true, spaceId: 'demo-space', serverUrl: 'https://sync.example.com',
          accountId: 'demo', deviceId: 'demo-mac', deviceName: 'MacBook Pro', status: 'live',
          lastError: null, lastSyncedAt: '2026-12-09T10:25:00+08:00', lastSyncAt: '2026-12-09T10:25:00+08:00',
          scopeHistory: true, scopeEdits: true, scopeSyncPending: false,
          pendingOpsCount: 0, pendingStatsCount: 0, hasCredentials: true,
          devices: structuredClone(demoDevices),
        }
        case 'sync_v2_list_edit_conflicts': return []
        case 'get_post_edit_records': return []
        case 'get_llm_model_cache': return null
        case 'save_llm_model_cache': return
        case 'list_llm_models': return ['gpt-6-luna', 'gpt-6-mini', 'gpt-5-mini']
        case 'preview_llm_reasoning': return {
          fields: '{"reasoning_effort":"minimal"}',
          source: 'lowest',
          supportedEfforts: ['minimal', 'low', 'medium', 'high'],
        }
        case 'get_transcribe_model_status': return {
          supported: true, platform: platform === 'windows' ? 'windows' : 'macos',
          architecture: platform ? 'x86_64' : 'aarch64', engineAvailable: true,
          source: 'hf-mirror', models: [],
        }
        case 'get_soniox_debug_harness_status': return {
          enabled: false, running: false, faultMode: 'none', mockScenario: null, mockUrl: null,
        }
        case 'begin_history_search': return ++historySearchId
        case 'get_history':
        case 'count_history': {
          const words = (args.query || '').toLowerCase().split(/\s+/u).filter(Boolean)
          const rows = history.filter(record => {
            const type = args.recordType || 'all'
            const isTranslation = record.mode.startsWith('translate_en')
            const isReading = record.mode === 'translate_read'
            if (type === 'failed' && !record.errorCode) return false
            if (type !== 'all' && type !== 'failed' && record.errorCode) return false
            if (type === 'dictation' && (isTranslation || isReading)) return false
            if (type === 'translation' && !isTranslation) return false
            if (type === 'translate_read' && !isReading) return false
            return words.every(word => [record.text, record.editedText, record.originalText].some(text => text?.toLowerCase().includes(word)))
          })
          if (command === 'count_history') return rows.length
          return structuredClone(rows.slice(args.offset, args.offset + args.limit))
        }
        case 'set_history_final_text': {
          const record = history.find(row => row.id === args.recordId)
          record.editedText = args.text === record.text ? null : args.text
          emit('history:updated', { id: record.id })
          return { editedText: record.editedText }
        }
        case 'delete_history_record': history.splice(history.findIndex(row => row.id === args.id), 1); return
        case 'get_build_info': return { version: '0.0.0', profile: 'release', commit: 'fixture', builtAt: '0' }
        case 'get_update_status': return { revision: 0, enabled: false, phase: 'idle', available: null, downloaded: 0, total: null, error: null, lastCheckedAt: null }
        case 'get_post_edit_settings': return { mode: 'off' }
        case 'get_sync_state': return { state: { status: 'live' }, deviceId: 'demo' }
        case 'get_input_devices': return [{ name: 'MacBook Pro Microphone', uid: 'demo-mic', isDefault: true }]
        case 'get_recent_target_apps': return []
        case 'get_output_mute_status': return { revision: 0, recording: false, support: 'supported', pendingRestores: [], recoveryError: null }
        case 'get_post_edit_test_status': return { enabled: false, status: 'disabled', reason: 'none', nativeCode: null }
        case 'summary_selection_hotkey_status':
        case 'apply_summary_selection_hotkey': {
          const bound = Boolean(args.config && args.enabled)
          return { bound, enabled: bound, conflictsWithDictation: false, conflictsWithReading: false, conflictsWithTranslation: false, display: null }
        }
        case 'read_selection_hotkey_status':
        case 'translate_selection_hotkey_status':
        case 'apply_translate_selection_hotkey': return { bound: true, enabled: true, conflictsWithDictation: false, conflictsWithReading: false, display: null }
        case 'list_tts_voices': return { customVoiceOnly: false, voices: [
          { id: 'zh-CN-XiaoxiaoNeural', name: 'Xiaoxiao', language: 'zh-CN' },
          { id: 'en-US-AriaNeural', name: 'Aria', language: 'en-US' },
        ] }
        case 'plugin:event|listen': { const id = ++nextId; listeners.set(id, args); return id }
        case 'plugin:event|unlisten': listeners.delete(args.eventId); return
        case 'apply_hotkey_config':
        case 'set_input_device':
        case 'plugin:window|set_theme': return
        case 'hud_ready': {
          const hudMode = params.get('hud')
          if (hudMode === 'summary') {
            const phase = params.get('phase') || 'summarizing'
            emit('state:hud_presentation', { mode: params.get('mode') || 'compact_read' })
            emit('state:reading', { phase, kind: 'summary', source: params.get('source') || 'selection', part: 2, total: 5 })
            if (phase === 'speaking') emit('state:caption', { text: english ? 'Two tests still need review.' : '还有两项测试需要复核。' })
            return
          }
          if (hudMode === 'reading') {
            emit('state:hud_presentation', { mode: 'caption' })
            emit('state:reading', { phase: 'speaking', kind: 'read', source: 'selection' })
            emit('state:caption', { text: english
              ? 'Select text, press the reading shortcut, and follow along with captions.'
              : '选中一段文字，按下朗读热键，就能一边听、一边看字幕。' })
            return
          }
          if (hudMode === 'recording') {
            emit('state:hud_presentation', { mode: 'batch' })
            emit('state:recording_style', { style: 'hands_free' })
            return
          }
          if (hudMode === 'waiting') {
            emit('state:hud_presentation', { mode: 'batch' })
            emit('state:recognizing', { is_recognizing: true })
            return
          }
          emit('state:hud_presentation', { mode: 'stream' })
          emit('state:recording_style', { style: 'hands_free' })
          // The last words are still in flux, as they are mid-utterance.
          emit('asr:event', english
            ? { text: 'Turn your ideas into words with VoiceX.', isFinal: false, committedLength: 26 }
            : { text: '用 VoiceX 说出想法，让语音变成文字。', isFinal: false, committedLength: 13 })
          return
        }
        default: throw new Error(`Screenshot fixture does not implement: ${command}`)
      }
    },
  }
}

const server = await createServer({
  server: { host: '127.0.0.1', port: 1523, strictPort: true, open: false },
  plugins: [{
    name: 'readme-screenshot-fixture',
    transformIndexHtml: { order: 'pre', handler: () => [{
      tag: 'script', injectTo: 'head-prepend',
      children: `(${installFixture.toString()})(${JSON.stringify(usage)})`,
    }] },
  }],
})
await server.listen()
console.log('README preview: http://127.0.0.1:1523/overview?lang=zh (lang=en, theme=dark)')
for (const signal of ['SIGINT', 'SIGTERM']) process.on(signal, async () => { await server.close(); process.exit() })
