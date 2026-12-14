// Run in a test desktop. The Lab receives in-process edges, not global F8.
// Only the temporary receiving editor can get the paste, on its private board.
import assert from 'node:assert/strict'
import { execFileSync, spawn } from 'node:child_process'
import { once } from 'node:events'
import { existsSync, mkdtempSync, readFileSync, readdirSync, rmSync, writeFileSync } from 'node:fs'
import { createServer } from 'node:http'
import { tmpdir } from 'node:os'
import { join } from 'node:path'
import { setTimeout as pause } from 'node:timers/promises'
import { fileURLToPath } from 'node:url'

assert.equal(process.platform, 'darwin')
const original = process.env.LAB_EXPECT
assert(original && process.env.LAB_SPEECH, 'Set LAB_SPEECH to a synthetic WAV and LAB_EXPECT to a phrase in it')
const here = fileURLToPath(new URL('.', import.meta.url))
const app = join(process.env.LAB_APP || join(here, '../target/VoiceX Lab.app'), 'Contents/MacOS/voicex-gpui')
const bridge = process.argv.includes('--bridge')
const newer = process.argv.includes('--new-copy')
const home = mkdtempSync(join(tmpdir(), 'vx-translate-'))
const editor = join(home, 'editor')
const expected = 'Meet me at the library.'
const env = { ...process.env, HOME: home, LAB_EXPECT: expected }
if (bridge) env.LAB_TEST_RDP = '1'
else delete env.LAB_TEST_RDP
const requests = []
let probes = 0
const server = createServer(async (req, res) => {
  if (req.method === 'HEAD') {
    probes++
    res.writeHead(200).end()
    return
  }
  const chunks = []
  for await (const chunk of req) chunks.push(chunk)
  requests.push(JSON.parse(Buffer.concat(chunks)))
  // Change the foreground app after recognition, while the model is busy.
  writeFileSync(join(home, 'switch'), '')
  await pause(850)
  res.writeHead(200, { 'Content-Type': 'application/json' })
  res.end(JSON.stringify({ choices: [{ message: { content: expected } }] }))
})

const children = []
function run(path, args, vars = env) {
  const child = spawn(path, args, { env: vars, stdio: 'inherit', timeout: 24000 })
  children.push(child)
  return { pid: child.pid, done: once(child, 'close').then(([code]) => code) }
}
async function waitFor(file) {
  for (let i = 0; i < 100; ++i) {
    if (existsSync(join(home, file))) return
    if (children.some(child => child.exitCode !== null)) throw new Error('Test editor exited before ' + file)
    await pause(40)
  }
  throw new Error('Missing editor signal ' + file)
}
try {
  execFileSync('swiftc', [join(here, 'InputProbe.swift'), '-o', editor])
  server.listen(0, '127.0.0.1')
  await once(server, 'listening')
  const receiver = run(editor, [newer ? 'copy' : 'receiver', home, 'synthetic_translation'])
  await waitFor('ready')
  const source = run(editor, ['source', home, 'synthetic_translation'])
  await waitFor('source-ready')
  const lab = run(app, ['--hidden', '--input-test', '--double-tap-test'], {
    ...env, LAB_EDITOR_PID: String(receiver.pid), LAB_EXPECT_ORIGINAL: original,
    LAB_TEST_POLISH_PORT: String(server.address().port),
  })
  const status = await lab.done
  writeFileSync(join(home, 'decided'), '')
  const editors = await Promise.all([source.done, receiver.done])
  assert.equal(status, 0)
  assert.deepEqual(editors, [0, 0])
  assert.equal(requests.length, 1)
  assert.equal(requests[0].messages[0].content, 'Translate fixture')
  assert(requests[0].messages.at(-1).content.includes(original))
  assert.equal(probes, 0) // WAV fixture uses no device or microphone prewarm.
  const dir = join(home, 'Library/Application Support/com.voicex.gpui-lab')
  const traceFile = join(dir, readdirSync(dir).find(s => s.endsWith('.tsv')))
  const trace = readFileSync(traceFile, 'utf8')
  assert(![expected, original, 'test-only', 'original synthetic clipboard', 'newer synthetic copy',
    'exclusive_hotkey true', 'device rate'].some(t => trace.includes(t)))
  const events = trace.split(/\r?\n/).map(line => line.split('\t')[2] || '')
  for (const event of ['ui_submit', 'translate_en', 'input_sent', 'dictation_saved']) {
    assert.equal(events.filter(e => e === event).length, 1, event)
  }
  let index = -1
  for (const step of ['target Some((' + source.pid + ', 0))', 'hands_free', 'translate_en',
    'asr_result', 'correction_started', 'correction_preview', /^render .* Correcting$/, 'correction_done',
    'input_stage queue', 'input_stage resolve', 'input_stage clipboard_backup', 'input_stage clipboard_write',
    'input_stage clipboard_verify', ...(bridge ? ['input_stage focus_away', 'input_stage focus_settle'] : []),
    'input_native_start', 'input_native_end', 'input_result posted',
    'input_target Some(' + receiver.pid + ')', 'input_sent', 'dictation_saved', 'history_mode translate_en_hands_free']) {
    index = events.findIndex((e, i) => i > index && (typeof step === 'string' ? e === step : step.test(e)))
    assert.notEqual(index, -1, 'Missing or out of order ' + step)
  }
  const time = name => Number(trace.split(/\r?\n/).find(s => s.endsWith('\t' + name))?.split('\t')[0]) / 1000
  const backup = time('input_stage clipboard_write') - time('input_stage clipboard_backup')
  const restored = time(newer ? 'input_stage restore_superseded' : 'input_stage restored') - time('input_native_end')
  assert.equal(events.includes('input_stage focus_acquire'), bridge)
  if (bridge) assert(backup >= 330, 'delayed owner was not measured in clipboard backup')
  assert(restored >= (bridge ? 3000 : 900), 'restore missing or too early')
  const report = execFileSync(process.execPath, [join(here, 'input-timings.mjs'), traceFile], { encoding: 'utf8' })
  assert(report.includes('pid=' + receiver.pid + ' posted'))
  assert(report.includes('clipboard_backup=' + backup.toFixed(1)))
  assert(report.includes(newer ? 'restore_superseded' : 'restored'))
  console.log(report.trim())
  console.log({ bridge, newer, backupMs: Math.round(backup), restoreCheckMs: Math.round(restored) })
  console.log('PASS synthetic double tap, translation, switch A to B, single paste and history')
} finally {
  for (const child of children) {
    if (child.exitCode === null && child.signalCode === null) child.kill()
  }
  server.close()
  rmSync(home, { recursive: true, force: true })
}
