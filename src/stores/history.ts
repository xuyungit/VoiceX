import { defineStore, acceptHMRUpdate } from 'pinia'
import { ref, computed } from 'vue'
import { invoke } from '@tauri-apps/api/core'

export type HistoryRecordType = 'all' | 'dictation' | 'translation' | 'translate_read' | 'failed'
export type AppUsageRange = 'today' | 'week' | 'month' | 'all'
export type OverviewScope = 'all' | 'local'

export interface ModelUsageItem {
    modelName: string
    usageCount: number
    totalCharacters: number
    totalDurationMs: number
    aiCorrectionCount: number
}

export interface ModelUsageResponse {
    asrModels: ModelUsageItem[]
    llmModels: ModelUsageItem[]
    totalDictations: number
    unattributedAsrCount: number
    unattributedLlmCount: number
    noLlmCount: number
    undatedCount: number
}

export interface OverviewDeviceSyncInfo {
    deviceId: string
    deviceName: string
    platform: string
    isLocal: boolean
    lastSyncedAt: string | null
}

export interface HistoryRecord {
    id: string
    timestamp: string
    text: string
    originalText: string | null
    aiCorrectionApplied: boolean
    llmInvoked: boolean
    mode: string
    durationMs: number
    audioPath: string | null
    isFinal: boolean
    errorCode: number
    errorMessage: string | null
    sourceDeviceId: string | null
    sourceDeviceName: string | null
    asrModelName: string | null
    llmModelName: string | null
    /** The user's final version when it differs from `text` (VoiceX output). */
    editedText: string | null
    targetAppPlatform: string | null
    targetAppKey: string | null
    targetAppName: string | null
    hasEditConflict?: boolean
    activeEditId?: string | null
}

export interface AppUsageStat {
    platform: string
    appKey: string
    appName: string
    usageCount: number
    totalCharacters: number
    totalDurationMs: number
    llmCount: number
    lastUsedAt: string
}

export interface DailyActivityPoint {
    localDate: string
    usageCount: number
    totalCharacters: number
    totalDurationMs: number
    llmCount: number
}

export interface DailyActivityResponse {
    startDate: string
    endDate: string
    priorCount: number
    priorCharacters: number
    priorDurationMs: number
    undatedCount: number
    undatedCharacters: number
    undatedDurationMs: number
    days: DailyActivityPoint[]
}

/** The text a dictation ended up as: the user's edit, else VoiceX's output. */
export const finalText = (record: HistoryRecord) => record.editedText ?? record.text

export interface TtsCounters {
    readCount: number
    translateCount: number
    summaryCount: number
    characters: number
    durationMs: number
    llmCount: number
}

export interface UsageStats {
    totalDurationMs: number
    totalCharacters: number
    llmCorrectionCount: number
    totalRecordingCount: number
    tts: TtsCounters
}

const emptyTtsCounters = (): TtsCounters => ({
    readCount: 0,
    translateCount: 0,
    summaryCount: 0,
    characters: 0,
    durationMs: 0,
    llmCount: 0
})

const emptyStats = (): UsageStats => ({
    totalDurationMs: 0,
    totalCharacters: 0,
    llmCorrectionCount: 0,
    totalRecordingCount: 0,
    tts: emptyTtsCounters()
})

const emptyModelStats = (): ModelUsageResponse => ({
    asrModels: [],
    llmModels: [],
    totalDictations: 0,
    unattributedAsrCount: 0,
    unattributedLlmCount: 0,
    noLlmCount: 0,
    undatedCount: 0,
})

export const useHistoryStore = defineStore('history', () => {
    const records = ref<HistoryRecord[]>([])
    const stats = ref(emptyStats())
    const localStats = ref(emptyStats())
    const isLoading = ref(false)
    const loadError = ref<string | null>(null)
    const hasMore = ref(true)
    const searchQuery = ref('')
    const recordType = ref<HistoryRecordType>('all')
    const targetAppKey = ref<string | null>(null)
    const hasFilters = computed(() => Boolean(searchQuery.value) || recordType.value !== 'all' || Boolean(targetAppKey.value))
    const statsRevision = ref(0)
    const overviewScope = ref<OverviewScope>('all')
    const appUsageRange = ref<AppUsageRange>('week')
    const appStats = ref<AppUsageStat[]>([])
    const weeklyTopApps = ref<AppUsageStat[]>([])
    const weeklyTotalCount = ref(0)
    const allAppsForFilter = ref<AppUsageStat[]>([])
    const dailyActivity = ref<DailyActivityResponse | null>(null)
    const modelStats = ref(emptyModelStats())
    const overviewDevices = ref<OverviewDeviceSyncInfo[]>([])

    // A panel can reuse its pending or completed request until a refresh or
    // range change. A failed load can be retried on the next visit.
    function statsRequestTracker() {
        let latest: { revision: number; range?: AppUsageRange } | undefined
        function has(range?: AppUsageRange) {
            return latest?.revision === statsRevision.value && latest.range === range
        }
        function begin(range?: AppUsageRange) {
            const request = { revision: statsRevision.value, range }
            latest = request
            return {
                current: () => latest === request && has(range),
                failed: () => { if (latest === request) latest = undefined }
            }
        }
        return { has, begin }
    }
    const appRequests = statsRequestTracker()
    const modelRequests = statsRequestTracker()
    const activityRequests = statsRequestTracker()
    // The app list and teaser can request weekly data independently.
    const weeklyRequests = statsRequestTracker()
    const pageSize = 20
    let refreshQueued = false
    let searchGeneration = 0
    let backendSearchId: number | null = null
    // Register resets in order even when a previous IPC reply is delayed.
    // Registration only bumps an atomic counter; it never waits for SQL.
    let registration = Promise.resolve()
    // True from a new search until its first page arrives; the previous
    // results stay on screen meanwhile.
    const searching = ref(false)
    // How many records the current search matches in all; null without a
    // search, or when counting failed (the list then says how many loaded).
    const total = ref<number | null>(null)
    // Rows edited under the current search stay listed even when the edit
    // stops them matching, so they do not vanish while being worked on.
    // `extras` are those kept only for that reason: the backend did not return
    // them, so they do not count towards the next page's offset.
    const pinned = new Set<string>()
    const extras = new Set<string>()
    const serverRowCount = () => records.value.filter(record => !extras.has(record.id)).length
    const newestFirst = (a: HistoryRecord, b: HistoryRecord) =>
        a.timestamp === b.timestamp ? (a.id < b.id ? 1 : -1) : (a.timestamp < b.timestamp ? 1 : -1)

    // Computed: group records by date
    const recordsByDate = computed(() => {
        const groups: Record<string, HistoryRecord[]> = {}

        for (const record of records.value) {
            const date = new Date(record.timestamp).toLocaleDateString('zh-CN', {
                year: 'numeric',
                month: 'long',
                day: 'numeric'
            })
            if (!groups[date]) {
                groups[date] = []
            }
            groups[date].push(record)
        }

        return groups
    })

    const formatStats = (source: UsageStats) => {
        const totalDurationMs = source?.totalDurationMs ?? 0
        const totalCharacters = source?.totalCharacters ?? 0
        const totalMinutes = Math.floor(totalDurationMs / 60000)
        const hours = Math.floor(totalMinutes / 60)
        const minutes = totalMinutes % 60

        return {
            totalTime: hours > 0 ? `${hours}小时${minutes}分钟` : `${minutes}分钟`,
            totalCharacters: totalCharacters.toLocaleString(),
            averageSpeed: totalMinutes > 0
                ? Math.round(totalCharacters / totalMinutes)
                : 0
        }
    }

    // Computed: formatted stats
    const formattedStats = computed(() => formatStats(stats.value))
    const formattedLocalStats = computed(() => formatStats(localStats.value))

    async function loadStats() {
        // Notify the mounted page once, without waiting for either total.
        const revision = ++statsRevision.value
        await Promise.all([
            invoke<UsageStats>('get_usage_stats', { scope: overviewScope.value })
                .then(result => { if (revision === statsRevision.value) stats.value = result })
                .catch(error => console.error('Failed to load stats:', error)),
            invoke<UsageStats>('get_local_usage_stats')
                .then(result => { if (revision === statsRevision.value) localStats.value = result })
                .catch(error => console.error('Failed to load local stats:', error))
        ])
    }

    function applyWeeklySnapshot(result: AppUsageStat[]) {
        weeklyTopApps.value = result.slice(0, 3)
        weeklyTotalCount.value = result.reduce((sum, item) => sum + item.usageCount, 0)
    }

    function loadOverviewPanels(showInsights: boolean) {
        const range = appUsageRange.value
        if ((showInsights || range === 'week') && !appRequests.has(range)) {
            void loadAppStats(range)
        }
        if (range !== 'week' && !weeklyRequests.has()) void loadWeeklyTopApps()
        if (!showInsights) return
        if (!modelRequests.has(range)) void loadModelStats(range)
        if (!activityRequests.has()) void loadDailyActivity()
    }

    function setAppUsageRange(range: AppUsageRange) {
        if (appUsageRange.value === range) return
        appUsageRange.value = range
        appStats.value = []
        modelStats.value = emptyModelStats()
    }

    async function loadAppStats(range: AppUsageRange = appUsageRange.value) {
        setAppUsageRange(range)
        const request = appRequests.begin(range)
        const week = range === 'week' ? weeklyRequests.begin() : null
        try {
            const result = await invoke<AppUsageStat[]>('get_app_usage_stats', {
                range,
                scope: overviewScope.value,
            })
            if (request.current()) appStats.value = result
            if (week?.current()) applyWeeklySnapshot(result)
        } catch (error) {
            request.failed()
            week?.failed()
            console.error('Failed to load app usage stats:', error)
        }
    }

    async function loadWeeklyTopApps() {
        const request = weeklyRequests.begin()
        try {
            const result = await invoke<AppUsageStat[]>('get_app_usage_stats', {
                range: 'week',
                scope: overviewScope.value,
            })
            if (request.current()) applyWeeklySnapshot(result)
        } catch (error) {
            request.failed()
            console.error('Failed to load weekly top apps:', error)
        }
    }

    async function loadAllAppsForFilter() {
        try {
            allAppsForFilter.value = await invoke<AppUsageStat[]>('get_app_usage_stats', {
                range: 'all',
                scope: 'all',
            })
        } catch (error) {
            console.error('Failed to load app filter options:', error)
        }
    }

    async function loadDailyActivity() {
        const request = activityRequests.begin()
        try {
            const result = await invoke<DailyActivityResponse>('get_daily_activity', {
                scope: overviewScope.value,
            })
            if (request.current()) dailyActivity.value = result
        } catch (error) {
            request.failed()
            console.error('Failed to load daily activity:', error)
        }
    }

    async function loadModelStats(range: AppUsageRange = appUsageRange.value) {
        const request = modelRequests.begin(range)
        try {
            const result = await invoke<ModelUsageResponse>('get_model_usage_stats', {
                range,
                scope: overviewScope.value,
            })
            if (request.current()) modelStats.value = result
        } catch (error) {
            request.failed()
            console.error('Failed to load model usage stats:', error)
        }
    }

    async function loadOverviewDevices() {
        try {
            overviewDevices.value = await invoke<OverviewDeviceSyncInfo[]>('get_overview_devices')
        } catch (error) {
            console.error('Failed to load overview devices:', error)
        }
    }

    async function setOverviewScope(scope: OverviewScope) {
        if (overviewScope.value === scope) return
        overviewScope.value = scope
        stats.value = emptyStats()
        appStats.value = []
        applyWeeklySnapshot([])
        modelStats.value = emptyModelStats()
        dailyActivity.value = null
        await loadStats()
    }

    async function loadHistory(reset = false) {
        if (isLoading.value) {
            if (reset) refreshQueued = true
            return
        }
        if (!reset && !hasMore.value) return
        const generation = searchGeneration

        try {
            isLoading.value = true
            const loaded = serverRowCount()
            const offset = reset ? 0 : loaded
            // A refresh keeps the depth already loaded; a new search starts at one page.
            const limit = reset && !searching.value ? Math.max(pageSize, loaded) : pageSize

            if (reset || backendSearchId === null) {
                backendSearchId = null
                const next = registration.then(() => invoke<number>('begin_history_search'))
                // loadHistory handles this request's error; later registrations
                // must still be allowed to run after a failed request.
                registration = next.then(() => undefined, () => undefined)
                const id = await next
                if (generation !== searchGeneration) return
                backendSearchId = id
            }
            const searchId = backendSearchId
            const filters: {
                searchId: number
                query: string
                recordType: HistoryRecordType
                targetAppKey?: string
            } = {
                searchId,
                query: searchQuery.value,
                recordType: recordType.value
            }
            if (targetAppKey.value) {
                filters.targetAppKey = targetAppKey.value
            }
            const result = await invoke<HistoryRecord[]>('get_history', { limit, offset, ...filters })
            if (generation !== searchGeneration) return

            const existing = new Map(records.value.map(record => [record.id, record]))
            // Normalize empty audio paths to null so UI buttons stay enabled only when playable
            const updated = result.map(item => {
                if (item.audioPath !== null && item.audioPath.trim() === '') {
                    item.audioPath = null
                }
                // Open details hold this object too; keep them current after an observed edit.
                const record = existing.get(item.id)
                return record ? Object.assign(record, item) : item
            })

            if (reset) {
                total.value = null
                const returned = new Set(updated.map(record => record.id))
                const kept = records.value.filter(record => pinned.has(record.id) && !returned.has(record.id))
                extras.clear()
                kept.forEach(record => extras.add(record.id))
                records.value = kept.length ? [...updated, ...kept].sort(newestFirst) : updated
            } else {
                records.value.push(...updated)
            }

            hasMore.value = result.length === limit
            loadError.value = null
            // Show the page now. Counts scan every matching text version and
            // run independently, including while the user loads another page.
            if (reset && hasFilters.value) {
                if (result.length < limit) {
                    // The first page already contains every match. In
                    // particular, an empty search must not scan twice.
                    total.value = result.length
                } else {
                    void invoke<number>('count_history', filters).then(count => {
                        if (generation === searchGeneration && searchId === backendSearchId) {
                            total.value = count
                        }
                    }).catch(error => {
                        if (generation === searchGeneration && searchId === backendSearchId) {
                            console.error('Failed to count history:', error)
                        }
                    })
                }
            }
        } catch (error) {
            if (generation !== searchGeneration) return
            console.error('Failed to load history:', error)
            loadError.value = String(error)
            // A failed new search must not leave the previous results looking like its own.
            if (searching.value) {
                records.value = []
                extras.clear()
                total.value = null
            }
        } finally {
            if (generation === searchGeneration) {
                isLoading.value = false
                searching.value = false
                if (refreshQueued) {
                    refreshQueued = false
                    await loadHistory(true)
                }
            }
        }
    }

    async function setSearch(query: string, type: HistoryRecordType, appKey: string | null = targetAppKey.value) {
        const normalized = query.trim().split(/\s+/u).filter(Boolean).join(' ')
        const normalizedApp = appKey && appKey.trim() ? appKey.trim() : null
        if (normalized === searchQuery.value && type === recordType.value && normalizedApp === targetAppKey.value) return
        // A slow previous query must not overwrite new results, errors or loading state.
        searchGeneration++
        refreshQueued = false
        searchQuery.value = normalized
        recordType.value = type
        targetAppKey.value = normalizedApp
        pinned.clear()
        loadError.value = null
        isLoading.value = false
        searching.value = true
        await loadHistory(true)
    }

    async function deleteRecord(id: string) {
        await invoke('delete_history_record', { id })
        records.value = records.value.filter(r => r.id !== id)
        if (total.value !== null && !extras.has(id)) total.value--
        pinned.delete(id)
        extras.delete(id)
        // A count may still be reading a snapshot from before the deletion.
        // Refresh filtered results under a new search ID, cancelling that count.
        await Promise.all([loadStats(), hasFilters.value ? loadHistory(true) : Promise.resolve()])
    }

    /** Saves a dictation's final text; returns once the change is stored. */
    async function setFinalText(id: string, text: string, expectedParentEditIds?: string[]) {
        const result = await invoke<{ editedText: string | null }>('set_history_final_text', {
            recordId: id,
            text,
            ...(expectedParentEditIds !== undefined ? { expectedParentEditIds } : {}),
        })
        const record = records.value.find(r => r.id === id)
        if (record) record.editedText = result.editedText
        // The save triggers a history refresh (history:updated), which re-runs
        // the search; keep this row in the list through it.
        if (hasFilters.value) pinned.add(id)
    }

    async function copyText(text: string) {
        await navigator.clipboard.writeText(text)
    }

    const hasOriginal = (record: HistoryRecord) => {
        return !!(record.originalText && record.originalText.length > 0)
    }

    return {
        records,
        stats,
        localStats,
        isLoading,
        loadError,
        hasMore,
        searchQuery,
        recordType,
        targetAppKey,
        hasFilters,
        searching,
        total,
        statsRevision,
        overviewScope,
        appUsageRange,
        appStats,
        weeklyTopApps,
        weeklyTotalCount,
        allAppsForFilter,
        dailyActivity,
        modelStats,
        overviewDevices,
        setSearch,
        recordsByDate,
        formattedStats,
        formattedLocalStats,
        loadStats,
        loadOverviewPanels,
        setAppUsageRange,
        loadAppStats,
        loadWeeklyTopApps,
        loadAllAppsForFilter,
        loadDailyActivity,
        loadModelStats,
        loadOverviewDevices,
        setOverviewScope,
        loadHistory,
        deleteRecord,
        setFinalText,
        copyText,
        hasOriginal
    }
})

if (import.meta.hot) {
    import.meta.hot.accept(acceptHMRUpdate(useHistoryStore, import.meta.hot))
}
