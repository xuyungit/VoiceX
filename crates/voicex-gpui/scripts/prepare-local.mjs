// Prepare only the Lab runtime. Never look in the installed app's model cache.
import { createHash } from 'node:crypto'
import { createReadStream, copyFileSync, existsSync, mkdirSync, readFileSync, readdirSync, renameSync, statSync } from 'node:fs'
import { execFileSync } from 'node:child_process'
import { join, resolve } from 'node:path'
import { fileURLToPath } from 'node:url'

const project = fileURLToPath(new URL('../', import.meta.url))
const root = resolve(project, '../..')
const cache = join(project, 'target/lab-assets')
const platform = { 'darwin-arm64': 'macos-aarch64', 'win32-x64': 'windows-x86_64' }[process.platform + '-' + process.arch]
if (!platform) throw Error('VoiceX Lab supports macOS arm64 and Windows x64')
const vendor = join(root, 'src-tauri/vendor/transcribe-cpp')
const engine = join(vendor, platform)
const catalog = JSON.parse(readFileSync(join(root, 'src/shared/transcribeAsrModels.json')))
const model = catalog.models[0]
const file = model.files[0]
const asset = join(cache, file.name)
const target = join(project, 'target/release/transcribe-cpp')
mkdirSync(cache, { recursive: true })

async function check(path) {
  if (statSync(path).size !== file.bytes) throw Error('Model size mismatch')
  const digest = createHash('sha256')
  for await (const data of createReadStream(path)) digest.update(data)
  if (digest.digest('hex') !== file.sha256) throw Error('Model SHA-256 mismatch')
}
if (!existsSync(asset)) {
  if (!process.argv.includes('--fetch')) throw Error('Run node scripts/prepare-local.mjs --fetch to download ' + file.name)
  const url = 'https://huggingface.co/' + model.repository + '/resolve/' + model.huggingfaceRevision + '/' + file.name
  execFileSync('curl', ['--disable', '--fail', '--location', '--proto', '=https', '--retry', '2', '--output', asset + '.part', url], { stdio: 'inherit' })
  await check(asset + '.part')
  renameSync(asset + '.part', asset)
} else {
  await check(asset)
}
mkdirSync(target, { recursive: true })
for (const name of readdirSync(engine).filter(f => /\.(dll|dylib)$/.test(f))) {
  copyFileSync(join(engine, name), join(target, name))
}
const vad = 'silero-vad-v6.2-F32.gguf'
copyFileSync(join(vendor, vad), join(target, vad))
copyFileSync(asset, join(target, file.name))
console.log('Verified', model.label, file.sha256)
