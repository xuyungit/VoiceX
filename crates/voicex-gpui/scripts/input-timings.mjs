// Usage: node scripts/input-timings.mjs [voicex.log|trace-*.tsv]. Print only fixed events,
// stage codes, PIDs and elapsed times. No clipboard, database or remote access.
import { createReadStream } from 'node:fs'
import { homedir } from 'node:os'
import { join } from 'node:path'
import { createInterface } from 'node:readline'

function labLog() {
  const base = process.platform === 'win32' ? process.env.LOCALAPPDATA : join(homedir(), 'Library/Application Support')
  return join(base, 'com.voicex.gpui-lab', 'logs', 'voicex.log')
}

const sessions = new Map()
const input = createReadStream(process.argv[2] || labLog())
for await (const line of createInterface({ input, crlfDelay: Infinity })) {
  const row = /^\[[^\]]+ voicex_gpui::stage\] session=(\d+) \+(\d+)us (.+)$/.exec(line)
  const [stamp, id, event] = row ? [row[2], row[1], row[3]] : line.split('\t', 3)
  // Monotonic timestamps and session IDs restart with each launch.
  if (id === '0' && event?.startsWith('build version=')) sessions.clear()
  if (!/^\d+$/.test(stamp) || !/^[1-9]\d*$/.test(id) || !event) continue
  const [key, code] = event.split(' ', 2)
  if (!/^(key_up|stop|stop_request|stream_dropped|asr_result|correction_started|correction_done|correction_failed|text_ready|input_stage|input_result|input_target|input_native_start|input_native_end|input_sent|injection_failed|injection_clipboard_refused)$/.test(key)) continue
  if (!sessions.has(id)) sessions.set(id, { stages: [] })
  const s = sessions.get(id)
  const at = Number(stamp) / 1000
  s[key] = at
  if (key === 'input_target') s.pid = code?.match(/^Some\((\d+)\)$/)?.[1]
  if (key === 'input_result' && /^[a-z_]+$/.test(code)) s.result = code
  if (key === 'input_stage' && /^[a-z_]+$/.test(code)) {
    if (code.startsWith('restore')) s.restore = { at, code }
    else s.stages.push({ at, code })
  }
}

function ms(from, to) {
  return to >= from ? (to - from).toFixed(1) : '-'
}

for (const [id, s] of sessions) {
  if (!s.input_target && !s.input_stage && !s.input_result) continue
  const stop = s.stop_request ?? s.key_up ?? s.stop
  const ready = s.text_ready ?? s.correction_done ?? s.correction_failed ?? s.asr_result
  const end = s.input_result ?? s.input_target
  const status = s.result ?? (s.input_sent ? 'posted' : s.injection_failed || s.injection_clipboard_refused ? 'failed' : 'incomplete')
  console.log('#' + id, 'pid=' + (s.pid ?? '-'), status, 'ms',
    'stop→asr=' + ms(stop, s.asr_result), 'asr→ready=' + ms(s.asr_result, ready),
    'ready→return=' + ms(ready, end), 'stop→return=' + ms(stop, end))
  // Native timestamps are emitted with the receipt and may arrive out of order.
  if (s.input_native_start) s.stages.push({ at: s.input_native_start, code: 'native' })
  if (s.input_native_end) s.stages.push({ at: s.input_native_end, code: 'cleanup' })
  s.stages.sort((a, b) => a.at - b.at)
  const spans = s.stages.map(({ at, code }, i) => code + '=' + ms(at, s.stages[i + 1]?.at ?? end))
  if (spans.length) console.log(' ', ...spans)
  if (s.restore) console.log(' ', s.restore.code, 'after native=' + ms(s.input_native_end, s.restore.at))
}
