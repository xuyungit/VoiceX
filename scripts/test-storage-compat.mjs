// Explicit offline integration suite. Neither client is launched as a desktop app.
import { spawnSync } from 'node:child_process'
import { createHash, randomUUID } from 'node:crypto'
import {
  appendFileSync, cpSync, mkdirSync, mkdtempSync, readdirSync, readFileSync, rmSync, writeFileSync,
} from 'node:fs'
import { tmpdir } from 'node:os'
import { dirname, join, resolve } from 'node:path'
import { fileURLToPath } from 'node:url'

const root = fileURLToPath(new URL('../', import.meta.url))
const core = join(root, 'crates/voicex-core')
const args = new Set(process.argv.slice(2))
const rehearsal = args.has('--profile-binaries')
// Keep the synthetic Phase 1.1 reference frozen. Real-profile rehearsals
// must use the actual last Tauri release (v0.23.1).
const revision = rehearsal ? '47252272f501f549c1d3b7db977f2d2ff0d259db'
  : 'a9e324ef7f9840453e005a44e186c90f86e0dc9f'
if (rehearsal && args.size !== 1) throw Error('Use --profile-binaries alone')
for (const arg of args) {
  if (!['--legacy-only', '--core-only', '--archive', '--profile-binaries'].includes(arg)) throw Error('Unknown option')
}
if (args.has('--legacy-only') && args.has('--core-only')) throw Error('Choose one client')

// Compile the exact bytes hashed here from fresh files. In particular a tar
// transfer can preserve mtimes older than the last build on the receiving host.
function stageInputs(dest) {
  const files = ['scripts/test-storage-compat.mjs', 'crates/voicex-core/Cargo.toml',
    'crates/voicex-core/Cargo.lock', 'sync-protocol/Cargo.toml']
  for (const dir of ['crates/voicex-core/src', 'crates/voicex-core/tests', 'sync-protocol/src', 'src/shared']) {
    for (const entry of readdirSync(join(root, dir), { recursive: true })) {
      if (/\.(rs|json)$/.test(entry)) files.push(dir + '/' + entry.replaceAll('\\', '/'))
    }
  }
  const hash = createHash('sha256')
  for (const path of files.sort()) {
    const data = readFileSync(join(root, path))
    const target = join(dest, path)
    mkdirSync(dirname(target), { recursive: true })
    writeFileSync(target, data)
    const digest = createHash('sha256').update(data).digest()
    hash.update(path).update('\0').update(digest)
  }
  return hash.digest('hex')
}

function run(cmd, argv, options = {}) {
  const result = spawnSync(cmd, argv, { cwd: root, stdio: ['ignore', 'pipe', 'inherit'],
    encoding: 'utf8', maxBuffer: 64 * 1024 * 1024, ...options })
  if (result.error) throw result.error
  if (result.status !== 0) {
    for (const line of result.stdout.split('\n')) {
      if (/^test [\w:]+ \.\.\. FAILED/.test(line)) console.error(line)
    }
    throw Error(`${cmd} exited with ${result.status}`)
  }
  return result.stdout
}

function compile(cwd, manifest, target, selection, fingerprint) {
  const out = run('cargo', ['test', '--locked', '--no-run', '--message-format=json-render-diagnostics',
    '--manifest-path', manifest, '--target-dir', target, ...selection], {
    cwd, env: { ...process.env, VX_COMPAT_BUILD: fingerprint },
  })
  const tests = out.trim().split('\n').map(line => JSON.parse(line)).filter(m => m.executable && m.profile.test)
  if (tests.length !== 1) throw Error('Expected a single test binary')
  return tests[0].executable
}

function legacy(dir, staged, fingerprint) {
  const tar = args.has('--archive') ? resolve(root, 'legacy.tar') : join(dir, 'legacy.tar')
  if (args.has('--archive')) {
    // A source-only transfer to a test machine without Git history.
    const hash = createHash('sha256').update(readFileSync(tar)).digest('hex')
    if (hash !== 'cd28bd933af416d7d4b6c9a81cf9b759d2b7b8d611e4fcff162cb34e996bb80e')
      throw Error('Wrong v0.23.0 archive')
  } else {
    run('git', ['archive', '--format=tar', '--output', tar, revision, 'src-tauri',
      'src/shared', 'sync-protocol', 'THIRD_PARTY_LICENSES', '.cargo'])
  }
  run('tar', ['-xf', tar, '-C', dir])
  const src = join(dir, 'src-tauri/src')
  cpSync(join(staged, 'tests/compat'), join(src, 'phase11'), { recursive: true })
  appendFileSync(join(src, 'lib.rs'), '\n#[cfg(test)] mod phase11;\n')
  // Expose private operations only inside the throwaway library test.
  for (const [file, adapter] of [['storage/database', 'database'], ['storage/history_search', 'readers'],
    ['sync_v2/engine', 'engine']]) {
    appendFileSync(join(src, file + '.rs'), '\ninclude!("../phase11/' + adapter + '.rs");\n')
  }
  console.log('Legacy', revision)
  const bin = compile(dir, 'src-tauri/Cargo.toml', join(core, 'target/legacy'), ['--lib'], fingerprint)
  const checks = run(bin, ['storage::database::tests::', 'sync_v2::engine::tests::outbox_'], { cwd: dir })
  const result = checks.match(/test result: ok\. ([1-9]\d*) passed/)
  if (!result) throw Error('Missing legacy storage and offline outbox tests')
  console.log('Legacy regression tests passed', result[1])
  return bin
}

const scenarios = {
  settings: ['seed', 'resave', 'update', 'verify'],
  migration: ['seed', 'convert', 'resave', 'verify'],
  corrupt: ['seed', 'reject', 'reject'],
  'unknown-enum': ['seed', 'reject', 'reject'],
  future: ['seed', 'reject', 'reject'],
  knowledge: ['seed', 'branch', 'resolve', 'verify'],
  history: ['seed', 'retry', 'branch', 'merge', 'delete', 'verify'],
  retention: ['seed', 'failed', 'page', 'verify'],
  replace: ['seed', 'swap', 'verify'],
  retry: ['seed', 'blocked', 'retry', 'verify'],
  pending: ['seed', 'blocked', 'flush', 'verify'],
  scope: ['seed', 'enable', 'narrow', 'verify'],
  batch: ['seed', 'partial', 'retry', 'verify'],
}
function suite(order, clients, fingerprint) {
  let count = 0
  const label = order.join(' -> ')
  for (const [name, steps] of Object.entries(scenarios)) {
    const dir = mkdtempSync(join(tmpdir(), 'vx11-'))
    const token = randomUUID()
    try {
      writeFileSync(join(dir, 'fixture'), token, { flag: 'wx' })
      for (const [i, step] of steps.entries()) {
        const client = order[i % order.length]
        const test = client === 'legacy' ? 'phase11::step' : 'step'
        const action = name + '/' + step
        try {
          const out = run(clients[client], ['--ignored', '--exact', test, '--nocapture'], {
            cwd: dir, env: { ...process.env, VX_FIXTURE: token, VX_ACTION: action },
          })
          if (!out.includes('completed ' + action + ' ' + fingerprint)) {
            throw Error('Missing completion or stale executable')
          }
          count++
        } catch (err) {
          console.error('FAIL', label, client, action)
          throw err
        }
      }
      console.log('PASS', label, name, steps.length, 'processes')
    } finally {
      rmSync(dir, { recursive: true, force: true })
    }
  }
  console.log('TOTAL', label, Object.keys(scenarios).length, 'scenarios', count, 'processes')
}

// Cargo keys local build artifacts by source path. Recreate the same empty
// build directory for this checkout so reruns reuse one incremental cache.
// Exclusive creation keeps us from modifying an existing directory.
const checkout = createHash('sha256').update(root).digest('hex').slice(0, 12)
const dir = join(tmpdir(), 'vx-build-' + checkout)
mkdirSync(dir, { mode: 0o700 })
try {
  const staged = join(dir, 'current', 'crates/voicex-core')
  const fingerprint = stageInputs(join(dir, 'current'))
  console.log('Phase 1.1', process.platform, process.arch, 'inputs SHA-256', fingerprint)
  const clients = {}
  if (!args.has('--core-only')) clients.legacy = legacy(dir, staged, fingerprint)
  if (rehearsal) {
    const gpui = join(root, 'crates/voicex-gpui')
    clients.gpui = compile(root, join(gpui, 'Cargo.toml'), join(gpui, 'target'),
      ['--bin', 'voicex-gpui', '--features', 'settings-ui-tests'], fingerprint)
    console.log(JSON.stringify(clients))
  } else {
    if (!args.has('--legacy-only')) clients.core = compile(root, join(staged, 'Cargo.toml'),
      join(core, 'target'), ['--test', 'roundtrip'], fingerprint)
    for (const name of Object.keys(clients)) suite([name], clients, fingerprint)
    if (clients.core && clients.legacy) {
      suite(['legacy', 'core'], clients, fingerprint)
      suite(['core', 'legacy'], clients, fingerprint)
    }
  }
} finally {
  rmSync(dir, { recursive: true, force: true })
}
