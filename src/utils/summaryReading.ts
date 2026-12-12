import prompts from '../shared/summaryReading.json'

export const summaryDetails = ['brief', 'standard', 'detailed'] as const
export type SummaryDetail = typeof summaryDetails[number]
export const detailMarker = '{{DETAIL}}'

export function summaryPrompts(locale: string) {
  return locale === 'zh-CN' ? prompts.zh : prompts.en
}

export function summaryTemplateState(template: string) {
  if (!template.trim()) return 'empty'
  const first = template.indexOf(detailMarker)
  if (first === -1) return 'custom'
  return first === template.lastIndexOf(detailMarker) ? 'linked' : 'duplicate'
}

export function previewSummary(template: string, locale: string, detail: SummaryDetail) {
  return template.replace(detailMarker, () => summaryPrompts(locale)[detail])
}
