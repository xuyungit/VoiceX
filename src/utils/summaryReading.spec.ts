import { summaryDetails, detailMarker, previewSummary, summaryPrompts, summaryTemplateState } from './summaryReading'

export function checkSummaryTemplate() {
  for (const locale of ['zh-CN', 'en-US']) {
    const prompts = summaryPrompts(locale)
    if (summaryTemplateState(prompts.template) !== 'linked') throw new Error(locale)
    for (const detail of summaryDetails) {
      const text = previewSummary(prompts.template, locale, detail)
      if (text.includes(detailMarker) || !text.includes(prompts[detail])) throw new Error(detail)
    }
  }
  const fixed = 'Read just the exceptions.'
  if (summaryTemplateState(fixed) !== 'custom' || previewSummary(fixed, 'en-US', 'brief') !== fixed) {
    throw new Error('A custom prompt without a marker must be used verbatim')
  }
  if (summaryTemplateState('  ') !== 'empty' || summaryTemplateState(detailMarker.repeat(2)) !== 'duplicate') {
    throw new Error('Invalid templates need a visible warning')
  }
}
