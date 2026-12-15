// Keep the default cargo build isolated. Only dev and release select the
// VoiceX identity. Launch the exact executable, never a bundle found by name.
import { execFileSync } from 'node:child_process'
import { copyFileSync, mkdirSync } from 'node:fs'
import { join, resolve } from 'node:path'
import { fileURLToPath } from 'node:url'

const [mode, ...args] = process.argv.slice(2)
// The updater switch is for packaging only. An ordinary release run is local.
const updater = mode === 'release' && args.includes('--build-only') && args.includes('--with-updater')
if (updater) args.splice(args.indexOf('--with-updater'), 1)
if (!['dev', 'release', 'lab'].includes(mode) ||
    (args.length && (args.length !== 1 || args[0] !== '--build-only'))) {
  throw Error('Usage: pnpm gpui dev|release|lab [--build-only] or pnpm gpui release --build-only --with-updater')
}
const cwd = fileURLToPath(new URL('../crates/voicex-gpui/', import.meta.url))
const target = resolve(cwd, process.env.CARGO_TARGET_DIR || 'target')
const env = { ...process.env, CARGO_TARGET_DIR: target }
const run = (cmd, argv) => execFileSync(cmd, argv, { cwd, env, stdio: 'inherit' })
const daily = mode !== 'lab'
const build = mode === 'dev' ? 'debug' : 'release'
const name = daily ? 'VoiceX' : 'VoiceX Lab'
const output = daily ? join(target, build) : target

let exe
if (process.platform === 'darwin') {
  run('/bin/bash', ['scripts/package-mac.sh', ...(daily ? [updater ? '--with-updater' : '--' + mode] : [])])
  exe = join(output, name + '.app', 'Contents/MacOS', daily ? 'VoiceX' : 'voicex-gpui')
} else if (process.platform === 'win32') {
  const { prepareRuntime } = await import('../crates/voicex-gpui/scripts/prepare-local.mjs')
  const { stageWindowsVcRuntime } = await import('./prepare-windows-vc-runtime.mjs')
  run('cargo', ['build', '--locked', '--bin', 'voicex-gpui',
    ...(daily ? ['--features', updater ? 'daily,official-updater' : 'daily'] : []), ...(build === 'release' ? ['--release'] : [])])
  const dir = join(output, name)
  mkdirSync(dir, { recursive: true })
  exe = join(dir, daily ? 'VoiceX.exe' : 'voicex-gpui.exe')
  try {
    copyFileSync(join(target, build, 'voicex-gpui.exe'), exe)
  } catch (error) {
    // Windows prevents overwriting a running image. Let that same image
    // notify its owner. Never report a successful build in this case.
    if (args.length || error.code !== 'EBUSY') throw error
    run(exe, [])
    process.exit(0)
  }
  stageWindowsVcRuntime(dir)
  prepareRuntime(join(dir, 'transcribe-cpp'))
} else {
  throw Error('VoiceX GPUI requires macOS or Windows')
}
console.log(exe)
if (args.length === 0) run(exe, [])
