import { computed } from 'vue'
import { useI18n } from 'vue-i18n'

export function useOverviewFormat() {
  const { t, locale } = useI18n()

  const formatDuration = (durationMs: number) => {
    const minutes = Math.floor(durationMs / 60000)
    const hours = Math.floor(minutes / 60)
    const remaining = minutes % 60
    if (hours > 0) {
      return remaining === 0
        ? t('overview.hoursOnly', { hours })
        : t('overview.hoursMinutes', { hours, minutes: remaining })
    }
    return t('overview.minutesOnly', { minutes: remaining })
  }

  const formatShortDuration = (durationMs: number) => {
    const totalSeconds = Math.round(durationMs / 1000)
    const minutes = Math.floor(totalSeconds / 60)
    const seconds = totalSeconds % 60
    if (minutes > 0) {
      return t('overview.minutesSeconds', { minutes, seconds })
    }
    return t('overview.secondsOnly', { seconds })
  }

  // Large totals in the reader's own short form: 124.4万 / 1.24M / 898.6K.
  // "morePrecision" keeps one decimal or three significant digits, whichever says more.
  const characters = computed(() => new Intl.NumberFormat(locale.value, {
    notation: 'compact',
    maximumFractionDigits: 1,
    maximumSignificantDigits: 3,
    roundingPriority: 'morePrecision',
  } as Intl.NumberFormatOptions))
  const count = computed(() => new Intl.NumberFormat(locale.value))

  return {
    formatDuration,
    formatShortDuration,
    formatCharacters: (value: number) => characters.value.format(value),
    formatCount: (value: number) => count.value.format(value),
  }
}
