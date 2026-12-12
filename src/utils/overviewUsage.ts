import type { AppUsageStat } from '../stores/history'

export type AppSortBy = 'count' | 'chars' | 'duration'
export type ModelKindTab = 'asr' | 'llm'
type Usage = Pick<AppUsageStat, 'usageCount' | 'totalCharacters' | 'totalDurationMs'>

const metrics = { count: 'usageCount', chars: 'totalCharacters', duration: 'totalDurationMs' } as const

export function usageShare(value: number, total: number) {
  return total > 0 ? Math.round((value / total) * 100) : 0
}

// Only app lists request a sort. Model lists keep the server's order and use counts.
export function usageBreakdown<T extends Usage>(items: readonly T[], sortBy?: AppSortBy) {
  const metric = metrics[sortBy ?? 'count']
  const ordered = sortBy ? [...items].sort((a, b) => b[metric] - a[metric]) : items
  const totals = { usageCount: 0, totalCharacters: 0, totalDurationMs: 0 }
  let max = 0
  for (const item of ordered) {
    totals.usageCount += item.usageCount
    totals.totalCharacters += item.totalCharacters
    totals.totalDurationMs += item.totalDurationMs
    max = Math.max(max, item[metric])
  }
  const rows = ordered.map(item => ({
    item,
    share: usageShare(item[metric], totals[metric]),
    // Even a tiny share gets a visible bar unless all values are zero.
    width: max > 0 ? Math.max(4, usageShare(item[metric], max)) : 0,
  }))
  return { totals, rows }
}
