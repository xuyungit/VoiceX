// Build from only the inputs that survive retiring the Tauri client.
import { execFileSync } from 'node:child_process'
import { copyFileSync, mkdirSync, mkdtempSync, rmSync } from 'node:fs'
import { tmpdir } from 'node:os'
import { dirname, join } from 'node:path'
import { fileURLToPath, pathToFileURL } from 'node:url'

const root = fileURLToPath(new URL('../', import.meta.url))
const work = mkdtempSync(join(tmpdir(), 'voicex-standalone-'))
const project = join(work, 'crates/voicex-gpui')
const target = join(work, 'target')
const home = join(work, 'home')
const env = { ...process.env, CARGO_TARGET_DIR: target, CARGO_PROFILE_DEV_DEBUG: '0' }
const cargo = (...args) => execFileSync('cargo', [...args, '--locked', '--offline'], {
  cwd: project, env, stdio: 'inherit'
})

try {
  const paths = execFileSync('git', ['ls-files', '-z', '--', 'crates/voicex-build',
    'crates/voicex-core', 'crates/voicex-desktop', 'crates/voicex-gpui',
    'sync-protocol', 'src/shared', '.cargo/config.toml'], { cwd: root, encoding: 'utf8' })
  for (const path of paths.split('\0').filter(Boolean)) {
    const dest = join(work, path)
    mkdirSync(dirname(dest), { recursive: true })
    copyFileSync(join(root, path), dest)
  }
  const dependencies = execFileSync('cargo', [
    'tree', '--locked', '--offline', '--edges', 'normal', '--prefix', 'none'
  ], { cwd: project, env, encoding: 'utf8' })
  if (/^(tauri|tauri-runtime|wry|webview2-com) /m.test(dependencies)) {
    throw Error('Unexpected Tauri or WebView dependency in GPUI')
  }
  cargo('build', '--bin', 'voicex-gpui')
  const bin = join(target, 'debug')
  const { prepareRuntime } = await import(pathToFileURL(join(project, 'scripts/prepare-local.mjs')))
  prepareRuntime(join(bin, 'transcribe-cpp'))
  mkdirSync(home)
  const exe = process.platform === 'win32' ? 'voicex-gpui.exe' : 'voicex-gpui'
  execFileSync(join(bin, exe), ['--check-package'], {
    cwd: bin, stdio: 'inherit', env: { ...env, HOME: home, LOCALAPPDATA: home, APPDATA: home }
  })
  cargo('test', '--lib', '--manifest-path', '../voicex-core/Cargo.toml', '--all-features')
  cargo('test', '--lib', '--manifest-path', '../voicex-desktop/Cargo.toml')
  cargo('test', '--bin', 'voicex-gpui', '--features',
    'settings-ui-tests,polish-integration,reading-llm-integration,stream-integration')
  console.log('Standalone GPUI build, native runtime, database and unit tests passed.')
} finally {
  rmSync(work, { recursive: true, force: true })
}
