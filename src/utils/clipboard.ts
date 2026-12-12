type Feedback = {
  success: (text: string) => void
  error: (text: string) => void
}

export function createCopyText(
  message: Feedback,
  t: (key: string, params?: Record<string, string>) => string,
  kind: 'text' | 'translation' | 'secret' = 'text'
) {
  return async (text: string) => {
    try {
      await navigator.clipboard.writeText(text)
    } catch (error) {
      // Never echo a clipboard error that could include a recovery key or invite code.
      if (kind === 'secret') {
        message.error(t('common.copyFailed'))
      } else {
        const reason = error instanceof Error ? error.message : String(error)
        message.error(kind === 'translation'
          ? t('history.translationCopyFailed', { reason })
          : t('common.copyFailedWithReason', { reason }))
      }
      return
    }
    message.success(kind === 'translation' ? t('history.translationCopied') : t('common.copied'))
  }
}
