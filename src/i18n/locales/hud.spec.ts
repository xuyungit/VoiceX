import readingErrors from '../../shared/readingErrors.json'
import { readingErrorText } from './hud'

export function checkReadingFailures() {
  for (const locale of ['zh-CN', 'en-US'] as const) {
    const message = (code: string) => readingErrorText(locale, code, true)
    for (const code of Object.keys(readingErrors.codes)) {
      if (!message(code)) throw new Error(`Missing ${locale} reading failure for ${code}`)
    }
    if (message('summary_empty') === message('summary_insufficient')) throw new Error('Missing reply and no facts differ')
    if (message('backend') === readingErrorText(locale, 'backend', false)) throw new Error('Missing summary voice failure')
    const limit = message('summary_limit:321:123')
    if (!limit?.includes('321') || !limit.includes('123')) throw new Error('Missing summary input length or limit')
    if (message('injection_failed') || message('constructor')) throw new Error('Unrelated errors must pass through')
  }
}
