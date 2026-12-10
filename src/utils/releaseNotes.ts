const ZH_PRIMARY_HEADINGS = new Set(['中文', '简体中文', '中文说明', '本版更新'])
const ZH_EXTRA_HEADINGS = new Set(['安装包'])
const EN_PRIMARY_HEADINGS = new Set(['english', "what's new", 'whats new'])

const CJK_RE = /[\u4e00-\u9fff]/
const LATIN_RE = /[A-Za-z]/

type Section = {
  heading: string | null
  body: string
}

function normalizeHeading(raw: string): string {
  return raw.trim().replace(/\s+/g, ' ')
}

function isZhHeading(heading: string | null): boolean {
  if (!heading) return false
  return ZH_PRIMARY_HEADINGS.has(heading) || ZH_EXTRA_HEADINGS.has(heading)
}

function isEnHeading(heading: string | null): boolean {
  if (!heading) return false
  return EN_PRIMARY_HEADINGS.has(heading.toLowerCase())
}

function trimRule(text: string): string {
  return text
    .replace(/^(?:\s*[-*_]{3,}\s*\n)+/, '')
    .replace(/(?:\n\s*[-*_]{3,}\s*)+$/, '')
    .trim()
}

function splitLevelTwoSections(markdown: string): Section[] {
  const lines = markdown.replace(/\r\n/g, '\n').split('\n')
  const sections: Section[] = []
  let heading: string | null = null
  let buffer: string[] = []
  let fence: string | null = null

  for (const line of lines) {
    const trimmed = line.trim()
    const fenceMatch = trimmed.match(/^(`{3,}|~{3,})/)
    if (fenceMatch) {
      const marker = fenceMatch[1][0]
      if (!fence) {
        fence = marker
      } else if (fence === marker) {
        fence = null
      }
      buffer.push(line)
      continue
    }

    if (!fence) {
      const headingMatch = line.match(/^##\s+(.+?)\s*#*\s*$/)
      if (headingMatch) {
        sections.push({ heading, body: buffer.join('\n') })
        heading = normalizeHeading(headingMatch[1])
        buffer = []
        continue
      }
    }
    buffer.push(line)
  }

  sections.push({ heading, body: buffer.join('\n') })
  return sections
}

function splitTopLevelHorizontalRules(markdown: string): string[] {
  const lines = markdown.replace(/\r\n/g, '\n').split('\n')
  const parts: string[] = []
  let buffer: string[] = []
  let fence: string | null = null

  for (const line of lines) {
    const trimmed = line.trim()
    const fenceMatch = trimmed.match(/^(`{3,}|~{3,})/)
    if (fenceMatch) {
      const marker = fenceMatch[1][0]
      if (!fence) fence = marker
      else if (fence === marker) fence = null
      buffer.push(line)
      continue
    }

    if (!fence && /^[-*_]{3,}$/.test(trimmed)) {
      parts.push(buffer.join('\n').trim())
      buffer = []
      continue
    }
    buffer.push(line)
  }

  parts.push(buffer.join('\n').trim())
  return parts.filter(Boolean)
}

/**
 * Extract only the release-notes section matching the active UI locale.
 * Supports VoiceX bilingual formats:
 * - `## 中文` / `## 简体中文` + `## English` (v0.19.3+)
 * - `## 本版更新` (+ `## 安装包`) + `## What's new` (v0.18.2–v0.19.1)
 * - Chinese block + `---` + English block (v0.19.2)
 * Falls back to the full notes when no bilingual split is present.
 */
export function extractLocalizedReleaseNotes(notes: string, locale: string): string {
  const trimmed = notes.trim()
  if (!trimmed) return ''

  const wantZh = locale.toLowerCase().startsWith('zh')
  const sections = splitLevelTwoSections(trimmed)
  const hasZh = sections.some((section) => isZhHeading(section.heading))
  const hasEn = sections.some((section) => isEnHeading(section.heading))

  if (hasZh && hasEn) {
    if (wantZh) {
      const picked: string[] = []
      for (const section of sections) {
        if (section.heading === null) {
          const intro = trimRule(section.body)
          if (intro && CJK_RE.test(intro)) picked.push(intro)
        } else if (ZH_PRIMARY_HEADINGS.has(section.heading)) {
          const body = trimRule(section.body)
          if (body) picked.push(body)
        } else if (ZH_EXTRA_HEADINGS.has(section.heading)) {
          const body = trimRule(section.body)
          if (body) picked.push(`### ${section.heading}\n\n${body}`)
        }
      }
      if (picked.length) return picked.join('\n\n')
    } else {
      const picked: string[] = []
      for (const section of sections) {
        if (isEnHeading(section.heading)) {
          const body = trimRule(section.body)
          if (body) picked.push(body)
        }
      }
      if (picked.length) return picked.join('\n\n')
    }
  }

  // Handle heading-less bilingual notes separated by `---` (e.g. v0.19.2).
  if (!hasZh && !hasEn) {
    const parts = splitTopLevelHorizontalRules(trimmed)
    if (parts.length === 2) {
      const firstIsZh = CJK_RE.test(parts[0])
      const secondIsEnOnly = !CJK_RE.test(parts[1]) && LATIN_RE.test(parts[1])
      if (firstIsZh && secondIsEnOnly) {
        return wantZh ? parts[0] : parts[1]
      }
      const secondIsZh = CJK_RE.test(parts[1])
      const firstIsEnOnly = !CJK_RE.test(parts[0]) && LATIN_RE.test(parts[0])
      if (firstIsEnOnly && secondIsZh) {
        return wantZh ? parts[1] : parts[0]
      }
    }
  }

  return trimmed
}
