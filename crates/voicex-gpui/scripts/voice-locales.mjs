// Keep search labels in step with src/utils/ttsVoices.ts without a JS runtime
// in the app. Regenerate with node scripts/voice-locales.mjs from the crate.
import { writeFileSync } from 'node:fs'

const alphabet = [...'abcdefghijklmnopqrstuvwxyz']
const pairs = alphabet.flatMap(a => alphabet.map(b => a + b))
function labels(type, codes) {
  const zh = new Intl.DisplayNames('zh-CN', { type, fallback: 'none' })
  const en = new Intl.DisplayNames('en', { type, fallback: 'none' })
  const order = new Intl.Collator('zh-CN')
  return codes.map(code => [code, zh.of(code), en.of(code)])
    .filter(([, name]) => name)
    .sort((a, b) => order.compare(a[1], b[1]))
}
const languages = labels('language', pairs.concat('fil', 'yue', 'wuu', 'nan', 'cmn', 'kok', 'mai', 'sat', 'haw', 'chr', 'ast', 'ceb', 'syr'))
const regions = labels('region', pairs.map(code => code.toUpperCase()).concat('419'))
writeFileSync(new URL('../src/shell/voice_locales.json', import.meta.url),
  JSON.stringify({ languages, regions }) + '\n')
