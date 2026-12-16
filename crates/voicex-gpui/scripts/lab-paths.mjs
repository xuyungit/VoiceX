// Resolve from the workspace root, including Cargo config and CARGO_TARGET_DIR.
import { execFileSync } from 'node:child_process'
import { join } from 'node:path'
import { fileURLToPath } from 'node:url'

export const root = fileURLToPath(new URL('../../../', import.meta.url))
const metadata = JSON.parse(execFileSync('cargo',
  ['metadata', '--locked', '--offline', '--no-deps', '--format-version', '1'], { cwd: root }))
export const targetDir = metadata.target_directory
export const version = metadata.packages.find(p => p.name === 'voicex-gpui').version
const mac = process.platform === 'darwin'
export const bundle = mac ? 'VoiceX Lab.app' : 'VoiceX Lab'
export const exe = mac ? 'Contents/MacOS/voicex-gpui' : 'voicex-gpui.exe'
export const labExecutable = join(process.env.LAB_APP || join(targetDir, bundle), exe)
