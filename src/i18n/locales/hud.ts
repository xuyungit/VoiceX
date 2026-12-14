import readingErrors from "../../shared/readingErrors.json"

export const hudMessages = {
  'zh-CN': {
    openingSilence: '暂未录到声音',
    error: '连接失败',
    readingChip: '朗读',
    readingPrepare: '正在准备朗读...',
    summaryChip: '概要朗读',
    summaryShort: '短文直接读',
    summarySource: '剪贴板',
    summaryGenerating: '正在生成概要…',
    summaryExtracting: '正在提取要点',
    summaryMerging: '正在合并概要…',
    translateReadChip: '翻译朗读',
    readingTranslating: '正在翻译...',
    readingPreprocessing: '正在整理文本...',
    readingClipboardChip: '朗读剪贴板',
    translateClipboardChip: '翻译剪贴板',
    injectionClipboardRefused: '无法备份剪贴板，听写已存入历史记录',
    injectionFailed: '文字未能完整输入，已保存到历史记录',
    noInputDevice: '未检测到麦克风，请连接后重试',
    audioStartFailed: '无法打开麦克风，请在设置中检查输入设备'
  },
  'en-US': {
    openingSilence: 'No sound yet',
    error: 'Connection failed',
    readingChip: 'Reading',
    readingPrepare: 'Preparing to read...',
    summaryChip: 'Summary',
    summaryShort: 'Short text',
    summarySource: 'Clipboard',
    summaryGenerating: 'Summarizing…',
    summaryExtracting: 'Extracting key points',
    summaryMerging: 'Combining summaries…',
    translateReadChip: 'Translate & read',
    readingTranslating: 'Translating...',
    readingPreprocessing: 'Tidying the text...',
    readingClipboardChip: 'Clipboard',
    translateClipboardChip: 'Translate clipboard',
    injectionClipboardRefused: 'Couldn’t back up the clipboard. Dictation saved in History',
    injectionFailed: 'Couldn’t type all of the text; it’s saved in History',
    noInputDevice: 'No microphone found; connect one and try again',
    audioStartFailed: 'Couldn’t open the microphone; check the input device in Settings'
  }
}

export function readingErrorText(locale: keyof typeof hudMessages, code: string, summary: boolean): string | undefined {
  const messages: Record<string, string> = readingErrors[locale]
  const overLimit = /^summary_limit:(\d+):(\d+)$/.exec(code)
  if (overLimit) {
    return messages.summaryLimit.replace('{chars}', overLimit[1]).replace('{limit}', overLimit[2])
  }
  if (summary && (code === 'backend' || code === 'start_timeout')) return messages.summaryVoiceFailed
  const codes: Record<string, string> = readingErrors.codes
  if (Object.prototype.hasOwnProperty.call(codes, code)) return messages[codes[code]]
}
