import { spawnSync } from 'node:child_process'
import { parseArgs } from 'node:util'

const { values } = parseArgs({
  options: {
    apply: { type: 'boolean' },
    'if-over-gib': { type: 'string' },
    help: { type: 'boolean', short: 'h' }
  }
})

if (values.help) {
  console.log('pnpm clean:rust [--apply] [--if-over-gib N]\n' +
    'Preview the VoiceX desktop package’s dev/test artifacts. --apply removes them.\n' +
    '--if-over-gib runs the cleanup only when the Cargo estimate exceeds N GiB.')
  process.exit(0)
}

const threshold = values['if-over-gib'] === undefined ? undefined : Number(values['if-over-gib'])
if (threshold !== undefined && (!Number.isFinite(threshold) || threshold <= 0)) {
  throw new Error('--if-over-gib requires a positive number of GiB')
}

function cargoClean(preview) {
  const args = ['clean', '--manifest-path', 'src-tauri/Cargo.toml', '--package', 'voicex',
    '--profile', 'dev', '--frozen', '--color', 'never']
  if (preview) args.push('--dry-run')
  const result = spawnSync('cargo', args, {
    cwd: new URL('../', import.meta.url),
    encoding: 'utf8',
    stdio: preview ? ['ignore', 'inherit', 'pipe'] : 'inherit'
  })
  if (preview && result.stderr) process.stderr.write(result.stderr)
  if (result.error) throw result.error
  if (result.status !== 0) process.exit(result.status ?? 1)
  return result.stderr
}

function estimatedBytes(report) {
  // Cargo omits the size when no bytes would be removed.
  const summary = report.match(/^\s*Summary[ \t]+(.+)$/m)?.[1]
  if (/^\d+ (?:files?|director(?:y|ies))$/.test(summary)) return 0
  const size = summary?.match(/,\s*(\d+(?:\.\d+)?)\s*(B|bytes?|[KMGTPE]iB) total$/)
  if (!size) throw new Error('Unrecognized Cargo dry-run summary: ' + summary)
  const bytesPerUnit = {
    B: 1, byte: 1, bytes: 1, KiB: 1024, MiB: 1024 ** 2, GiB: 1024 ** 3,
    TiB: 1024 ** 4, PiB: 1024 ** 5, EiB: 1024 ** 6
  }
  return Number(size[1]) * bytesPerUnit[size[2]]
}

if (!values.apply || threshold !== undefined) {
  const report = cargoClean(true)
  if (threshold !== undefined && estimatedBytes(report) <= threshold * 1024 ** 3) {
    console.log(`Skipping cleanup. The Cargo estimate is at or below ${threshold} GiB.`)
    process.exit(0)
  }
}

if (values.apply) cargoClean(false)
