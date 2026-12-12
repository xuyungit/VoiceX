import { usageBreakdown, usageShare } from './overviewUsage'

function check(condition: boolean, message: string) {
  if (!condition) throw new Error(message)
}

const first = { usageCount: 1, totalCharacters: 120, totalDurationMs: 1000 }
const second = { usageCount: 3, totalCharacters: 80, totalDurationMs: 99000 }

export function checkAppUsageMetrics() {
  const items = [first, second]
  const { rows, totals } = usageBreakdown(items, 'chars')
  check(totals.usageCount === 4 && totals.totalCharacters === 200 && totals.totalDurationMs === 100000, 'Sum all metrics')
  check(rows[0].item === first && rows[0].share === 60 && rows[1].width === 67, 'Shares use the total, bars use the maximum')
  const time = usageBreakdown(items, 'duration').rows
  check(time[0].item === second && time[1].share === 1 && time[1].width === 4, 'Small bars stay visible without inflating shares')
  check(usageBreakdown(items, 'count').rows[0].share === 75 && items[0] === first, 'Sorting must not reorder store data')
  check(usageShare(3, 10) === 30, 'Weekly highlights use the full count including unlisted apps')
}

export function checkModelUsageOrderAndEmptyValues() {
  const { rows } = usageBreakdown([first, second])
  check(rows[0].item === first && rows[0].share === 25 && rows[0].width === 33, 'Keep model order and compare by usage count')
  const zero = usageBreakdown([{ ...first, usageCount: 0 }]).rows[0]
  check(zero.share === 0 && zero.width === 0, 'An all-zero list shows no bar')
  check(usageBreakdown([]).rows.length === 0, 'Empty data has no ranked rows')
}
