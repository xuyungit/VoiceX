// Run natively on macOS arm64 or Windows x64. Never install or update a user copy.
import assert from 'node:assert/strict'
import { execFileSync } from 'node:child_process'
import { createHash } from 'node:crypto'
import { copyFileSync, mkdirSync, mkdtempSync, readFileSync, readdirSync, rmSync } from 'node:fs'
import { tmpdir } from 'node:os'
import { join, resolve } from 'node:path'
import { fileURLToPath } from 'node:url'
import { prepareRuntime, runtimeFiles } from './prepare-local.mjs'

const project = fileURLToPath(new URL('../', import.meta.url))
const target = resolve(project, process.env.CARGO_TARGET_DIR || 'target')
const mac = process.platform === 'darwin'
const env = { ...process.env, CARGO_NET_OFFLINE: 'true', CARGO_TARGET_DIR: target }
const run = (cmd, args, options) => execFileSync(cmd, args, { cwd: project, env, stdio: 'inherit', ...options })
const cargo = JSON.parse(run('cargo', ['metadata', '--locked', '--offline', '--no-deps', '--format-version', '1'], { stdio: 'pipe' }))
const version = cargo.packages.find(p => p.name === 'voicex-gpui').version
const name = 'VoiceX-Lab-' + version + '-' + process.platform + '-' + process.arch
const packages = join(target, 'lab-packages')
mkdirSync(packages, { recursive: true })
const output = mkdtempSync(join(packages, name + '-'))
const bundle = mac ? 'VoiceX Lab.app' : 'VoiceX Lab'
const app = join(output, bundle)
const exe = mac ? 'Contents/MacOS/voicex-gpui' : 'voicex-gpui.exe'
const runtime = mac ? 'Contents/Resources/transcribe-cpp' : 'transcribe-cpp'
const archive = join(output, name + '.zip')
const expected = [exe, ...runtimeFiles().map(f => runtime + '/' + f)]
if (mac) {
  run('/bin/bash', ['scripts/package-mac.sh', app])
  expected.push('Contents/Info.plist', 'Contents/_CodeSignature/CodeResources',
    'Contents/Resources/icon.icns', 'Contents/MacOS/qwen-asr')
} else {
  run('cargo', ['build', '--release', '--locked', '--offline', '--bin', 'voicex-gpui'])
  mkdirSync(app)
  copyFileSync(join(target, 'release', exe), join(app, exe))
  const { stageWindowsVcRuntime } = await import('../../../scripts/prepare-windows-vc-runtime.mjs')
  expected.push(...stageWindowsVcRuntime(app))
  prepareRuntime(join(app, runtime))
}

function inventory(dir, prefix = '') {
  return readdirSync(dir, { withFileTypes: true }).flatMap(entry => {
    const path = join(dir, entry.name)
    const relative = prefix + entry.name
    if (entry.isDirectory()) return inventory(path, relative + '/')
    assert.ok(entry.isFile(), 'Unexpected link in bundle: ' + relative)
    return [[relative, createHash('sha256').update(readFileSync(path)).digest('hex')]]
  }).sort(([a], [b]) => a.localeCompare(b))
}

const before = inventory(app)
assert.deepEqual(before.map(([path]) => path).sort(), expected.sort(), 'Unexpected bundle content')
const temp = mkdtempSync(join(tmpdir(), 'voicex-package-'))
try {
  const extracted = join(temp, '解压验证 Lab')
  mkdirSync(extracted)
  if (mac) {
    run('ditto', ['-c', '-k', '--norsrc', '--keepParent', app, archive])
    run('ditto', ['-x', '-k', archive, extracted])
  } else {
    run('tar.exe', ['-a', '-cf', archive, '-C', output, bundle])
    run('tar.exe', ['-xf', archive, '-C', extracted])
  }
  const unpacked = join(extracted, bundle)
  assert.deepEqual(inventory(unpacked), before, 'Archive differs from staged bundle')
  if (mac) {
    run('codesign', ['--verify', '--deep', '--strict', unpacked])
    const plist = key => run('plutil', ['-extract', key, 'raw', '-o', '-', join(unpacked, 'Contents/Info.plist')], { stdio: 'pipe' }).toString().trim()
    assert.equal(plist('CFBundleIdentifier'), 'com.voicex.gpui-lab')
    assert.equal(plist('CFBundleShortVersionString'), version)
  }
  const profile = join(temp, 'profile')
  mkdirSync(profile)
  const isolated = { ...env, RUST_LOG: 'info', HOME: profile, LOCALAPPDATA: profile, TMP: temp, TEMP: temp, TMPDIR: temp }
  run(join(unpacked, exe), ['--check-package'], { env: isolated, cwd: temp, timeout: 30000 })
  const logs = join(profile, mac ? 'Library/Application Support' : '', 'com.voicex.gpui-lab')
  const trace = readFileSync(join(logs, 'logs', 'voicex.log'), 'utf8')
  assert.ok(trace.includes('build version=' + version + ' '))
  assert.match(trace, /package_ok commit=\S+ profile=release built=[1-9]\d+/)
  if (env.VOICEX_SOURCE_COMMIT) assert.ok(trace.includes('commit=' + env.VOICEX_SOURCE_COMMIT + ' '))
  assert.deepEqual(inventory(unpacked), before, 'Startup changed the program directory')
  console.log('PASS', version, before.length, 'files, archive, runtime, VAD, isolated database and diagnostics')
  console.log(app, archive)
} finally {
  rmSync(temp, { recursive: true, force: true })
}
