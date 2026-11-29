import { spawnSync } from 'node:child_process'
import { readFileSync } from 'node:fs'

const artifactLog = process.argv[2]
const binaries = readFileSync(artifactLog, 'utf8')
  .trim()
  .split(/\r?\n/)
  .map(line => JSON.parse(line))
  .filter(message => message.reason === 'compiler-artifact' && message.profile.test && message.executable)

if (binaries.length === 0) throw new Error('Cargo produced no unit test binaries')

for (const { target, executable } of binaries) {
  console.log(`Running Rust unit tests for ${target.name}`)
  const { status, error, signal } = spawnSync(executable, {
    cwd: new URL('../src-tauri/', import.meta.url),
    stdio: 'inherit'
  })
  if (error) throw error
  if (signal) throw new Error(`${target.name} terminated by ${signal}`)
  if (status !== 0) process.exit(status)
}
