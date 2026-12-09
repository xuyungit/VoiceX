import { copyFileSync, existsSync, mkdirSync, readdirSync, writeFileSync } from 'node:fs'
import { execFileSync } from 'node:child_process'
import { join } from 'node:path'
import { fileURLToPath } from 'node:url'

const root = fileURLToPath(new URL('../', import.meta.url))

// Required by transcribe.dll, ggml*.dll, and VoiceX.exe (Rust MSVC dynamic CRT).
const REQUIRED_DLLS = ['msvcp140.dll', 'vcruntime140.dll', 'vcruntime140_1.dll']
// Companion dot-libraries shipped alongside msvcp140.dll in VS 2019/2022/2026 CRT.
const COMPANION_DLLS = ['msvcp140_1.dll', 'msvcp140_2.dll']

function listDirsSortedDesc(dir) {
  if (!existsSync(dir)) return []
  return readdirSync(dir, { withFileTypes: true })
    .filter(entry => entry.isDirectory())
    .map(entry => entry.name)
    .sort((a, b) => b.localeCompare(a, undefined, { numeric: true }))
}

function findCrtDirUnderRedist(redistRoot) {
  const x64Dir = join(redistRoot, 'x64')
  for (const name of listDirsSortedDesc(x64Dir)) {
    if (/^Microsoft\.VC14\d+\.CRT$/i.test(name)) {
      const candidate = join(x64Dir, name)
      if (REQUIRED_DLLS.every(dll => existsSync(join(candidate, dll)))) {
        return candidate
      }
    }
  }
  return null
}

function findCrtDirUnderVsInstall(installDir) {
  const msvcRedist = join(installDir, 'VC', 'Redist', 'MSVC')
  for (const ver of listDirsSortedDesc(msvcRedist)) {
    const found = findCrtDirUnderRedist(join(msvcRedist, ver))
    if (found) return found
  }
  return null
}

function queryVswhereInstallPath() {
  const programFilesX86 = process.env['ProgramFiles(x86)'] || 'C:\\Program Files (x86)'
  const vswhere = join(programFilesX86, 'Microsoft Visual Studio', 'Installer', 'vswhere.exe')
  if (!existsSync(vswhere)) return null
  try {
    const output = execFileSync(
      vswhere,
      [
        '-latest',
        '-products',
        '*',
        '-requires',
        'Microsoft.VisualStudio.Component.VC.Tools.x86.x64',
        '-property',
        'installationPath',
      ],
      { encoding: 'utf8', stdio: ['ignore', 'pipe', 'ignore'] },
    ).trim()
    return output || null
  } catch {
    return null
  }
}

function locateVcCrtDir() {
  // 1. Explicit developer shell / CI environment variable.
  if (process.env.VCToolsRedistDir) {
    const found = findCrtDirUnderRedist(process.env.VCToolsRedistDir)
    if (found) return found
  }

  // 2. Official Visual Studio Locator (vswhere.exe).
  const vsInstall = queryVswhereInstallPath()
  if (vsInstall) {
    const found = findCrtDirUnderVsInstall(vsInstall)
    if (found) return found
  }

  // 3. Direct scan of standard Visual Studio installation directories.
  const roots = [process.env.ProgramFiles, process.env['ProgramFiles(x86)']].filter(Boolean)
  const editions = ['Enterprise', 'Professional', 'Community', 'BuildTools', 'Preview']
  const years = ['2026', '2022', '2019']
  for (const base of roots) {
    for (const year of years) {
      for (const edition of editions) {
        const found = findCrtDirUnderVsInstall(join(base, 'Microsoft Visual Studio', year, edition))
        if (found) return found
      }
    }
  }

  throw new Error(
    'Could not locate x64 Visual C++ Redistributable CRT DLLs (msvcp140.dll, vcruntime140.dll, vcruntime140_1.dll). ' +
      'Install Visual Studio Build Tools with the C++ x64 redistributable component or set VCToolsRedistDir.',
  )
}

/**
 * Stages official Visual C++ x64 redistributable CRT DLLs from the local Visual Studio
 * toolchain into `src-tauri/target/windows-vc-runtime/` and writes a Tauri config patch
 * that bundles them alongside `VoiceX.exe` for per-user app-local deployment.
 *
 * Returns the path to the generated Tauri config JSON file.
 */
export function prepareWindowsVcRuntime() {
  const crtDir = locateVcCrtDir()
  const stagingDir = join(root, 'src-tauri', 'target', 'windows-vc-runtime')
  mkdirSync(stagingDir, { recursive: true })

  const resources = {}
  const dllsToCopy = [
    ...REQUIRED_DLLS,
    ...COMPANION_DLLS.filter(dll => existsSync(join(crtDir, dll))),
  ]

  for (const dll of dllsToCopy) {
    const src = join(crtDir, dll)
    if (!existsSync(src)) {
      throw new Error(`Missing required Visual C++ runtime DLL: ${src}`)
    }
    copyFileSync(src, join(stagingDir, dll))
    resources[`target/windows-vc-runtime/${dll}`] = dll
  }

  const relativeConfigPath = 'src-tauri/target/windows-vc-runtime/tauri.vc-runtime.conf.json'
  const configPath = join(root, relativeConfigPath)
  writeFileSync(
    configPath,
    JSON.stringify({ bundle: { resources } }, null, 2) + '\n',
    'utf8',
  )
  console.log(
    `[prepare-windows-vc-runtime] Staged ${dllsToCopy.join(', ')} from ${crtDir}`,
  )
  return relativeConfigPath
}
