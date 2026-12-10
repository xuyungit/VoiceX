import { extractLocalizedReleaseNotes } from './releaseNotes'

function assertEqual(actual: string, expected: string, label?: string) {
  if (actual !== expected) {
    throw new Error(
      `${label ? label + ': ' : ''}expected ${JSON.stringify(expected)}, got ${JSON.stringify(actual)}`,
    )
  }
}

export function checkReleaseNotesSplitsStandardZhAndEnSections() {
  const raw = [
    '## 中文',
    '',
    '- **统一微光 HUD**。升级视觉。',
    '- **图标更新**。',
    '',
    '## English',
    '',
    '- **Unified luminous HUD** — Refreshed visuals.',
    '- **Modernized icons**.',
  ].join('\n')

  assertEqual(
    extractLocalizedReleaseNotes(raw, 'zh-CN'),
    '- **统一微光 HUD**。升级视觉。\n- **图标更新**。',
    'zh-CN standard',
  )
  assertEqual(
    extractLocalizedReleaseNotes(raw, 'en-US'),
    '- **Unified luminous HUD** — Refreshed visuals.\n- **Modernized icons**.',
    'en-US standard',
  )
}

export function checkReleaseNotesHandlesSimplifiedChineseAndLegacyHeadings() {
  const simplified = '## 简体中文\n\n- 中文条目\n\n## English\n\n- English item\n'
  assertEqual(extractLocalizedReleaseNotes(simplified, 'zh-CN'), '- 中文条目', 'zh simplified')
  assertEqual(extractLocalizedReleaseNotes(simplified, 'en-US'), '- English item', 'en simplified')

  const legacy = [
    'VoiceX 0.19.1 简介。',
    '',
    '## 本版更新',
    '',
    '- 新增统计。',
    '',
    '## 安装包',
    '',
    '- macOS DMG',
    '',
    '---',
    '',
    "## What's new",
    '',
    '- Added statistics.',
  ].join('\n')

  assertEqual(
    extractLocalizedReleaseNotes(legacy, 'zh-CN'),
    'VoiceX 0.19.1 简介。\n\n- 新增统计。\n\n### 安装包\n\n- macOS DMG',
    'zh legacy',
  )
  assertEqual(
    extractLocalizedReleaseNotes(legacy, 'en-US'),
    '- Added statistics.',
    'en legacy',
  )
}

export function checkReleaseNotesHandlesHorizontalRuleSplitAndSingleLanguage() {
  const hrBilingual = [
    'VoiceX 0.19.2 显示系统图标。',
    '',
    '- **图标**：新增图标。',
    '',
    '---',
    '',
    'VoiceX 0.19.2 shows system icons.',
    '',
    '- **Icons**: Added icons.',
  ].join('\n')

  assertEqual(
    extractLocalizedReleaseNotes(hrBilingual, 'zh-CN'),
    'VoiceX 0.19.2 显示系统图标。\n\n- **图标**：新增图标。',
    'zh horizontal rule',
  )
  assertEqual(
    extractLocalizedReleaseNotes(hrBilingual, 'en-US'),
    'VoiceX 0.19.2 shows system icons.\n\n- **Icons**: Added icons.',
    'en horizontal rule',
  )

  const single = '- Only one language note.'
  assertEqual(extractLocalizedReleaseNotes(single, 'zh-CN'), single, 'single language zh')
  assertEqual(extractLocalizedReleaseNotes(single, 'en-US'), single, 'single language en')
}
