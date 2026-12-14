import assert from 'node:assert/strict'
import { mkdtempSync, readdirSync, rmSync, writeFileSync } from 'node:fs'
import { tmpdir } from 'node:os'
import { join } from 'node:path'
import test from 'node:test'
import { prepareRuntime } from './prepare-local.mjs'

test('clean and incremental packages contain the engine and VAD only', t => {
  const dir = mkdtempSync(join(tmpdir(), 'voicex-runtime-'))
  t.after(() => rmSync(dir, { recursive: true, force: true }))
  prepareRuntime(dir)
  const clean = readdirSync(dir).sort()
  assert.ok(clean.some(name => /\.(dll|dylib)$/.test(name)))
  assert.deepEqual(clean.filter(name => name.endsWith('.gguf')), ['silero-vad-v6.2-F32.gguf'])
  writeFileSync(join(dir, 'Qwen3-ASR-0.6B-Q4_K_M.gguf'), 'previous build')
  prepareRuntime(dir)
  assert.deepEqual(readdirSync(dir).sort(), clean)
  writeFileSync(join(dir, 'other.gguf'), 'unknown file')
  assert.throws(() => prepareRuntime(dir), /Unexpected file/)
})
