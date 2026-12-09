import { spawnSync } from 'node:child_process'
import { createRequire } from 'node:module'
import { prepareQwenEngine } from './prepare-qwen-engine.mjs'
import { prepareWindowsVcRuntime } from './prepare-windows-vc-runtime.mjs'

const require = createRequire(import.meta.url)
const tauriCliBin = require.resolve('@tauri-apps/cli/tauri.js')

const args = process.argv.slice(2)
const targetIndex = args.findIndex(arg => arg === '--target' || arg === '-t')
const target = targetIndex >= 0 ? args[targetIndex + 1] : args.find(arg => arg.startsWith('--target='))?.split('=')[1]
const isHelp = args.includes('--help') || args.includes('-h')
const appleSilicon = target ? target === 'aarch64-apple-darwin' : process.platform === 'darwin' && process.arch === 'arm64'
const windowsX64 = target
  ? target === 'x86_64-pc-windows-msvc'
  : process.platform === 'win32' && process.arch === 'x64'

function insertConfigArg(configValue) {
  const separator = args.indexOf('--')
  args.splice(separator < 0 ? args.length : separator, 0, '--config', configValue)
}

if (['dev', 'build', 'bundle'].includes(args[0]) && appleSilicon && !isHelp) {
  prepareQwenEngine()
  insertConfigArg(JSON.stringify({ bundle: { externalBin: ['binaries/qwen-asr'] } }))
}
if (['build', 'bundle'].includes(args[0]) && windowsX64 && !isHelp) {
  const vcRuntimeConfigPath = prepareWindowsVcRuntime()
  insertConfigArg(vcRuntimeConfigPath)
}
// Invoke the local @tauri-apps/cli Node entrypoint directly (without shell: true)
// so argv boundaries and paths containing spaces are preserved verbatim on Windows.
const result = spawnSync(process.execPath, [tauriCliBin, ...args], { stdio: 'inherit' })
if (result.error) throw result.error
process.exit(result.status ?? 1)
