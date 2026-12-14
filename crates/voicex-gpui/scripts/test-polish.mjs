// Desktop integration with a synthetic WAV, a fresh Lab DB and loopback only.
// Like test-hud-retry.mjs, checks submitted frames, not display presentation.
import assert from 'node:assert/strict'
import { once } from 'node:events'
import { mkdtempSync, readFileSync, readdirSync, rmSync } from 'node:fs'
import { createServer } from 'node:http'
import { tmpdir } from 'node:os'
import { join } from 'node:path'
import { spawn } from 'node:child_process'
import { fileURLToPath } from 'node:url'

const mac = process.platform === 'darwin'
// On a locked desktop macOS may suspend all presentation callbacks.
const eventsOnly = process.argv.includes('--events-only')
if (eventsOnly) console.log('SKIP HUD render check, verifying events and storage only')
const app = fileURLToPath(new URL(mac ? '../target/VoiceX Lab.app/Contents/MacOS/voicex-gpui'
  : '../target/release/voicex-gpui.exe', import.meta.url))
const original = process.env.LAB_EXPECT
assert(original && process.env.LAB_SPEECH, 'Set LAB_SPEECH to a synthetic WAV and LAB_EXPECT to a phrase in it')
for (const translation of [false, true]) {
  for (const fail of [false, true]) await check(translation, fail)
}
async function check(translation, fail) {
  const polished = translation ? 'Meet me at the library.' : '已经整理好的合成测试结果。'
  const home = mkdtempSync(join(tmpdir(), 'vx-polish-'))
  const requests = []
  const server = createServer(async (req, res) => {
    const chunks = []
    for await (const chunk of req) chunks.push(chunk)
    requests.push({ path: req.url, key: req.headers.authorization, body: JSON.parse(Buffer.concat(chunks)) })
    const body = fail ? { error: 'test-only-error' } : { choices: [{ message: { content: polished } }] }
    setTimeout(() => {
      res.writeHead(fail ? 401 : 200, { 'Content-Type': 'application/json' })
      res.end(JSON.stringify(body))
    }, 800)
  })
  server.listen(0, '127.0.0.1')
  await once(server, 'listening')
  try {
    const env = {
      ...process.env, [mac ? 'HOME' : 'LOCALAPPDATA']: home,
      LAB_TEST_POLISH_PORT: String(server.address().port),
      LAB_EXPECT: fail ? original : polished,
    }
    if (!fail) env.LAB_EXPECT_ORIGINAL = original
    else delete env.LAB_EXPECT_ORIGINAL
    const args = ['--dictation-test', '--hidden']
    if (translation) args.push('--double-tap-test')
    const child = spawn(app, args, { env, timeout: 70000 })
    let out = ''
    child.stdout.on('data', b => { out += b })
    child.stderr.on('data', b => { out += b })
    const [status] = await once(child, 'close')
    assert.equal(status, 0, out.slice(-1000))
    assert.match(out, /PASS offline dictation/)
    assert.equal(requests.length, 1)
    assert.equal(requests[0].path, '/v1/chat/completions')
    assert.equal(requests[0].key, 'Bearer test-only')
    assert(requests[0].body.messages.at(-1).content.includes(original))
    const dir = join(home, mac ? 'Library/Application Support' : '', 'com.voicex.gpui-lab')
    const trace = readFileSync(join(dir, readdirSync(dir).find(n => n.endsWith('.tsv'))), 'utf8')
    assert(![original, polished, 'test-only', 'input_sent', 'device rate',
      'hotkey_bindings ', 'exclusive_hotkey true'].some(t => trace.includes(t)))
    const rows = trace.split(/\r?\n/).map(line => line.split('\t'))
    let index = -1
    const next = re => {
      index = rows.findIndex(([,id,event],i) => i > index && id === '1' && re.test(event))
      assert(index !== -1, `Missing or out of order ${re}`)
      return Number(rows[index][0])
    }
    if (translation) {
      next(/^hands_free$/)
      next(/^translate_en$/)
      assert.equal(rows.filter(([, , e]) => e === 'ui_submit').length, 1)
      assert(trace.includes('history_mode translate_en_hands_free'))
      assert.equal(requests[0].body.messages[0].content, 'Translate fixture')
    }
    next(/^asr_result$/)
    const start = next(/^correction_started$/)
    const delay = next(/^correction_preview$/) - start
    assert(delay >= 145000)
    if (!eventsOnly) next(/^render .* Correcting$/)
    next(fail ? /^correction_failed$/ : /^correction_done$/)
    next(/^dictation_saved$/)
    console.log('PASS', translation ? 'translate' : 'polish', fail ? 'HTTP 401 original retained' : 'corrected and original retained',
      Math.round(delay / 1000), 'ms to preview')
  } finally {
    server.close()
    rmSync(home, { recursive: true, force: true })
  }
}
