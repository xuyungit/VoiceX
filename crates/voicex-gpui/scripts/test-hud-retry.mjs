// Run on an interactive desktop. Check GPUI submissions and native visibility,
// not physical display timing. The fixture never starts capture or opens a DB.
import assert from 'node:assert/strict'
import { spawnSync } from 'node:child_process'
import { mkdtempSync, readdirSync, readFileSync, rmSync } from 'node:fs'
import { tmpdir } from 'node:os'
import { join } from 'node:path'
import { fileURLToPath } from 'node:url'

const mac = process.platform === 'darwin'
const exe = fileURLToPath(new URL(mac
  ? '../target/VoiceX Lab.app/Contents/MacOS/voicex-gpui'
  : '../target/release/voicex-gpui.exe', import.meta.url))
const root = mkdtempSync(join(tmpdir(), 'voicex-hud-'))
const env = { ...process.env, RUST_LOG: 'info', VOICEX_TRACE_FRAMES: '1', [mac ? 'HOME' : 'LOCALAPPDATA']: root }
const dir = join(root, mac ? 'Library/Application Support' : '', 'com.voicex.gpui-lab')
const app = spawnSync(exe, ['--hud-retry-test', '--hidden'], { env, timeout: 30000, stdio: 'inherit' })
if (app.error) throw app.error
assert.equal(app.status, 0, `Lab failed, see ${dir}`)
if (mac) {
  const log = readFileSync(join(dir, 'logs', 'voicex.log'), 'utf8')
  assert.doesNotMatch(log, /handling (?:resize|move) for window .*RefCell already borrowed/)
}
const file = join(dir, readdirSync(dir).find(f => f.endsWith(`-${app.pid}.tsv`)))
const rows = readFileSync(file, 'utf8').trim().split(/\r?\n/).map(line => line.split('\t'))
// Paint callbacks can fire even if the bottom-aligned HUD is outside the client area.
if (process.platform === 'win32') {
  const placements = rows.filter(([, , event]) => event.startsWith('placement '))
  assert.ok(placements.length >= 5, 'Expected prewarm and four HUD placements')
  for (const [, , event] of placements) {
    const fields = Object.fromEntries(event.split(' ').slice(1).map(pair => pair.split('=')))
    assert.ok(fields.viewport && fields.client, event)
    assert.equal(fields.viewport, fields.client, `Stale GPUI viewport: ${event}`)
    const [w, h] = fields.viewport.split('x').map(Number)
    assert.ok(w > 0 && Math.abs(h - 152) * Number(fields.scale) <= 1, event)
  }
}

let cursor = 0
function expect(epoch, pattern) {
  while (cursor < rows.length) {
    const [, id, event] = rows[cursor++]
    if (Number(id) === epoch && pattern.test(event)) return event
  }
  assert.fail(`Missing or out of order in ${file}: ${epoch} ${pattern}`)
}

for (const [i, style] of ['Classic', 'Classic', 'Enhanced', 'Enhanced'].entries()) {
  const epoch = i + 1
  expect(epoch, /^shown visible=true .*active=false/)
  expect(epoch, new RegExp(`^render 1 ${style} PushToTalk$`))
  const [, , , , width, height] = expect(epoch, /^paint /).split(' ')
  assert.equal(width, height, `Expected the round recording icon in ${file}`)
  if (mac) {
    const visible = /^hud_space .*shown=true active_space=true exposed=true frames=[1-9]\d* key=false$/
    const first = expect(epoch, visible)
    if (epoch % 2 === 0) {
      expect(epoch, /^hud_replaced resume=true$/)
      const next = expect(epoch, visible)
      assert.notEqual(first.split(' ')[1], next.split(' ')[1], 'Expected a new HUD panel')
    }
  }
  if (epoch % 2) {
    expect(epoch, /^session_error$/)
    expect(epoch, /^render .* Error$/)
    expect(epoch, /^paint /)
  } else {
    assert(!rows.some(([, id, event]) => Number(id) === epoch && /^render .* Error$/.test(event)),
      `Error reappeared on retry in ${file}`)
  }
  expect(epoch, /^hud_clear$/)
  expect(epoch, /^hidden visible=false /)
}
expect(0, /^exit$/)
rmSync(root, { recursive: true })
console.log('PASS Classic and Enhanced: error, transparent frame, native hide, recording icon')
