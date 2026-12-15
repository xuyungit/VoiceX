// Prepare only the Lab runtime. Never look in the installed app's model cache.
import { createHash } from 'node:crypto'
import { createReadStream, copyFileSync, existsSync, mkdirSync, readFileSync, readdirSync, renameSync, statSync, unlinkSync } from 'node:fs'
import { execFileSync } from 'node:child_process'
import { join, resolve } from 'node:path'
import { fileURLToPath } from 'node:url'

const project = fileURLToPath(new URL('../', import.meta.url))
const root = resolve(project, '../..')
const cache = join(project, 'target/lab-assets')
const platform = { 'darwin-arm64': 'macos-aarch64', 'win32-x64': 'windows-x86_64' }[process.platform + '-' + process.arch]
if (!platform) throw Error('VoiceX Lab supports macOS arm64 and Windows x64')
const vendor = join(root, 'crates/voicex-desktop/vendor/transcribe-cpp')
const engine = join(vendor, platform)
const catalog = JSON.parse(readFileSync(join(root, 'src/shared/transcribeAsrModels.json')))
const model = catalog.models[0]
const file = model.files[0]
const asset = join(cache, file.name)

async function check(path) {
  if (statSync(path).size !== file.bytes) throw Error('Model size mismatch')
  const digest = createHash('sha256')
  for await (const data of createReadStream(path)) digest.update(data)
  if (digest.digest('hex') !== file.sha256) throw Error('Model SHA-256 mismatch')
}

// Only the standalone developer binary may opt into an extra, read-only Q4.
// Never copy the contents of a development output directory into a package.
async function developmentModel(fetch) {
  mkdirSync(cache, { recursive: true })
  if (!existsSync(asset)) {
    if (!fetch) throw Error('Run node scripts/prepare-local.mjs --fetch to download ' + file.name)
    const url = 'https://huggingface.co/' + model.repository + '/resolve/' + model.huggingfaceRevision + '/' + file.name
    execFileSync('curl', ['--disable', '--fail', '--location', '--proto', '=https', '--retry', '2', '--output', asset + '.part', url], { stdio: 'inherit' })
    await check(asset + '.part')
    renameSync(asset + '.part', asset)
  } else {
    await check(asset)
  }
  console.log('Verified', model.label, file.sha256)
}

const vad = 'silero-vad-v6.2-F32.gguf'
export function runtimeFiles() {
  const libs = readdirSync(engine).filter(f => /\.(dll|dylib)$/.test(f))
  if (!libs.length) throw Error('Missing transcribe.cpp runtime in ' + engine)
  return [...libs, vad]
}

export function prepareRuntime(target, withModel = false) {
  mkdirSync(target, { recursive: true })
  const files = runtimeFiles()
  const allowed = new Set(files)
  if (withModel) allowed.add(file.name)
  // An incremental build may still contain a previous generated copy.
  // The developer cache and user-managed model directories are separate.
  for (const name of readdirSync(target)) {
    if (allowed.has(name)) continue
    if (!catalog.models.some(m => m.files.some(f => f.name === name))) {
      throw Error('Unexpected file in transcribe.cpp output: ' + name)
    }
    unlinkSync(join(target, name))
  }
  for (const name of files) copyFileSync(join(name === vad ? vendor : engine, name), join(target, name))
  if (withModel) copyFileSync(asset, join(target, file.name))
}

if (resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  const args = process.argv.slice(2)
  if (args[0] === '--app' && args.length === 2) {
    prepareRuntime(join(args[1], 'Contents/Resources/transcribe-cpp'))
  } else {
    if (args.some(arg => !['--with-model', '--fetch'].includes(arg))) {
      throw Error('Usage: prepare-local.mjs [--with-model] [--fetch]')
    }
    const withModel = args.length > 0
    if (withModel) await developmentModel(args.includes('--fetch'))
    prepareRuntime(join(project, 'target/release/transcribe-cpp'), withModel)
  }
}
