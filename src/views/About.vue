<script setup lang="ts">
import { computed, ref, onMounted } from 'vue'
import { invoke } from '@tauri-apps/api/core'
import { openUrl } from '@tauri-apps/plugin-opener'
import { NButton, NSwitch, useMessage } from 'naive-ui'
import { useI18n } from 'vue-i18n'
import appIcon from '../../src-tauri/icons/128x128@2x.png'
import { useSettingsStore } from '../stores/settings'
import { useUpdatesStore, UPDATE_ERROR_CODES, type ReleaseNoteEntry } from '../stores/updates'
import SettingsSection from '../components/settings/SettingsSection.vue'
import SettingRow from '../components/settings/SettingRow.vue'
import { renderMarkdown } from '../utils/markdown'
import { extractLocalizedReleaseNotes } from '../utils/releaseNotes'

const GITHUB_REPO_URL = 'https://github.com/xuyungit/VoiceX'
const GITHUB_RELEASES_URL = 'https://github.com/xuyungit/VoiceX/releases'

type BuildInfo = {
  version: string
  profile: string
  commit: string
  builtAt: string
}

type RenderedReleaseNote = {
  version: string
  publishedAt: number | null
  html: string
}

const version = ref('—')
const buildProfile = ref('—')
const commit = ref('—')
const builtAt = ref('—')
const settingsStore = useSettingsStore()
const updatesStore = useUpdatesStore()
const message = useMessage()
const { t, locale } = useI18n()

const enableDiagnostics = computed({
  get: () => settingsStore.settings.enableDiagnostics,
  set: (v: boolean) => settingsStore.updateSetting('enableDiagnostics', v)
})

const versionBadge = computed(() => {
  if (!version.value || version.value === '—') return ''
  return version.value.startsWith('v') ? version.value : `v${version.value}`
})

const profileLabel = computed(() => {
  if (!buildProfile.value || buildProfile.value === 'unknown') return '—'
  return buildProfile.value === 'release'
    ? 'Release'
    : buildProfile.value === 'debug'
      ? 'Debug'
      : buildProfile.value
})

const commitLabel = computed(() => {
  if (!commit.value || commit.value === 'unknown') return '—'
  return commit.value
})

function formatTime(seconds: number) {
  return new Date(seconds * 1000).toLocaleString(locale.value, { hour12: false })
}

function formatDate(seconds: number) {
  return new Date(seconds * 1000).toLocaleDateString(locale.value)
}

const builtAtLabel = computed(() => {
  const seconds = Number(builtAt.value)
  if (!Number.isFinite(seconds) || seconds <= 0) return '—'
  return formatTime(seconds)
})

const autoCheckUpdates = computed({
  get: () => settingsStore.settings.autoCheckUpdates,
  set: (v: boolean) => settingsStore.updateSetting('autoCheckUpdates', v)
})

const update = computed(() => updatesStore.status)
const available = computed(() => update.value?.available ?? null)
const updateErrorLabel = computed(() => {
  const error = update.value?.error
  return error && (UPDATE_ERROR_CODES as readonly string[]).includes(error)
    ? t(`about.updateErrors.${error}`) : error
})

const releaseEntries = computed<RenderedReleaseNote[]>(() => {
  const offer = available.value
  if (!offer) return []
  const rawEntries: ReleaseNoteEntry[] = offer.releases?.length
    ? offer.releases
    : [{ version: offer.version, notes: offer.notes, publishedAt: offer.publishedAt }]
  return rawEntries
    .map((entry) => {
      const localized = entry.notes ? extractLocalizedReleaseNotes(entry.notes, locale.value) : ''
      return {
        version: entry.version,
        publishedAt: entry.publishedAt,
        html: localized ? renderMarkdown(localized) : ''
      }
    })
    .filter((entry) => entry.html.length > 0)
})

const isMultiRelease = computed(() => releaseEntries.value.length > 1)

const updateNotesTitle = computed(() => {
  const offer = available.value
  if (!offer) return ''
  if (isMultiRelease.value) {
    return t('about.updateNotesMultiTitle', {
      version: offer.version,
      count: releaseEntries.value.length
    })
  }
  return t('about.updateNotesTitle', { version: offer.version })
})

async function openExternal(url: string) {
  try {
    await openUrl(url)
  } catch (error) {
    console.error('[about] failed to open link:', url, error)
  }
}

// Links in the notes open in the system browser, not inside the app window.
async function openNotesLink(event: MouseEvent) {
  const link = (event.target as HTMLElement).closest('a')
  if (!link) return
  event.preventDefault()
  await openExternal(link.href)
}

const updateStatusLabel = computed(() => {
  const status = update.value
  if (!status) return '—'
  if (status.phase === 'checking') return t('about.updateChecking')
  if (status.available) return t('about.updateAvailable', { version: status.available.version })
  if (status.phase === 'upToDate') return t('about.updateUpToDate')
  if (status.phase === 'awaitingPackage') return t('about.updateAwaitingPackage')
  if (status.phase === 'error') return t('about.updateCheckFailed')
  return t('about.updateNotChecked')
})

const installProgressLabel = computed(() => {
  const status = update.value
  if (!status) return ''
  if (status.phase === 'installing') return t('about.updateInstalling')
  if (status.phase !== 'downloading') return ''
  if (status.total) {
    const percent = Math.min(100, Math.floor((status.downloaded / status.total) * 100))
    return t('about.updateDownloadingPercent', { percent })
  }
  return t('about.updateDownloadingMb', { mb: (status.downloaded / 1048576).toFixed(1) })
})

// The backend's own refusals arrive as codes; updater failures also land in
// the status (shown under the row), so they need no toast.
function reportActionError(error: unknown) {
  const code = String(error)
  if ((UPDATE_ERROR_CODES as readonly string[]).includes(code)) {
    message.warning(t(`about.updateErrors.${code}`))
  } else {
    console.error('[updates]', error)
  }
}

async function checkForUpdate() {
  try {
    await updatesStore.check()
  } catch (error) {
    reportActionError(error)
  }
}

async function installUpdate() {
  const expectedVersion = available.value?.version
  if (!expectedVersion) return
  try {
    const outcome = await updatesStore.install(expectedVersion)
    if (outcome === 'refreshed') message.info(t('about.updateRefreshed'))
    if (outcome === 'upToDate') message.info(t('about.updateUpToDate'))
    if (outcome === 'awaitingPackage') message.info(t('about.updateAwaitingPackage'))
  } catch (error) {
    reportActionError(error)
  }
}

async function openLogsFolder() {
  try {
    await invoke('open_logs_dir')
  } catch (error) {
    message.error(t('about.openLogsFailed', { reason: String(error) }))
  }
}

onMounted(async () => {
  try {
    const info = await invoke<BuildInfo>('get_build_info')
    version.value = info.version
    buildProfile.value = info.profile
    commit.value = info.commit
    builtAt.value = info.builtAt
  } catch (error) {
    console.error('Failed to load build info:', error)
  }
})
</script>

<template>
  <div class="page settings-page">
    <header class="about-hero">
      <div class="about-brand">
        <img :src="appIcon" alt="" class="about-app-icon" width="46" height="46" />
        <div class="about-brand-copy">
          <div class="about-title-row">
            <h1 class="page-title">VoiceX</h1>
            <span v-if="versionBadge" class="version-pill">{{ versionBadge }}</span>
          </div>
          <p class="about-tagline">{{ t('about.tagline') }}</p>
        </div>
      </div>

      <div class="about-links">
        <button
          type="button"
          class="about-link-btn"
          :title="GITHUB_REPO_URL"
          @click="openExternal(GITHUB_REPO_URL)"
        >
          <svg class="about-link-icon" viewBox="0 0 16 16" fill="currentColor" aria-hidden="true">
            <path d="M8 0C3.58 0 0 3.58 0 8c0 3.54 2.29 6.53 5.47 7.59.4.07.55-.17.55-.38 0-.19-.01-.82-.01-1.49-2.01.37-2.53-.49-2.69-.94-.09-.23-.48-.94-.82-1.13-.28-.15-.68-.52-.01-.53.63-.01 1.08.58 1.23.82.72 1.21 1.87.87 2.33.66.07-.52.28-.87.51-1.07-1.78-.2-3.64-.89-3.64-3.95 0-.87.31-1.59.82-2.15-.08-.2-.36-1.02.08-2.12 0 0 .67-.21 2.2.82.64-.18 1.32-.27 2-.27.68 0 1.36.09 2 .27 1.53-1.04 2.2-.82 2.2-.82.44 1.1.16 1.92.08 2.12.51.56.82 1.27.82 2.15 0 3.07-1.87 3.75-3.65 3.95.29.25.54.73.54 1.48 0 1.07-.01 1.93-.01 2.2 0 .21.15.46.55.38A8.013 8.013 0 0 0 16 8c0-4.42-3.58-8-8-8Z" />
          </svg>
          <span>{{ t('about.github') }}</span>
        </button>
        <button
          type="button"
          class="about-link-btn"
          :title="GITHUB_RELEASES_URL"
          @click="openExternal(GITHUB_RELEASES_URL)"
        >
          <svg class="about-link-icon" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true">
            <path d="M12 8v4l3 2" />
            <circle cx="12" cy="12" r="9" />
          </svg>
          <span>{{ t('about.allReleases') }}</span>
          <svg class="about-link-ext" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.6" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true">
            <path d="M5.5 3.5h7v7" />
            <path d="M12.5 3.5 4 12" />
          </svg>
        </button>
      </div>
    </header>

    <SettingsSection :title="t('about.updates')">
      <SettingRow v-if="!update?.enabled" :label="t('about.updatesOfficialOnly')" />
      <template v-else>
        <SettingRow :label="updateStatusLabel">
          <template #status>
            <div v-if="update.error" class="update-error">{{ updateErrorLabel }}</div>
            <div v-if="update.lastCheckedAt">{{ t('about.updateLastChecked', { time: formatTime(update.lastCheckedAt) }) }}</div>
          </template>
          <NButton size="small" :loading="update.phase === 'checking'" :disabled="updatesStore.working" @click="checkForUpdate">
            {{ t('about.updateCheckNow') }}
          </NButton>
        </SettingRow>
        <SettingRow v-if="available" :label="updateNotesTitle" stacked>
          <template #status>
            <span v-if="available.publishedAt">{{ t('about.updatePublished', { time: formatTime(available.publishedAt) }) }}</span>
          </template>
          <div class="update-body">
            <div
              v-if="releaseEntries.length"
              class="update-notes"
              :class="{ 'is-multi': isMultiRelease }"
              @click="openNotesLink"
            >
              <template v-if="!isMultiRelease">
                <div class="release-entry-body" v-html="releaseEntries[0].html" />
              </template>
              <template v-else>
                <article
                  v-for="entry in releaseEntries"
                  :key="entry.version"
                  class="release-entry"
                >
                  <div class="release-entry-head">
                    <span class="release-entry-version">v{{ entry.version }}</span>
                    <span v-if="entry.publishedAt" class="release-entry-date">{{ formatDate(entry.publishedAt) }}</span>
                  </div>
                  <div class="release-entry-body" v-html="entry.html" />
                </article>
              </template>
            </div>
            <div class="update-actions">
              <button
                type="button"
                class="update-releases-link"
                @click="openExternal(GITHUB_RELEASES_URL)"
              >
                <span>{{ t('about.viewAllReleases') }}</span>
                <svg class="about-link-ext" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.6" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true">
                  <path d="M5.5 3.5h7v7" />
                  <path d="M12.5 3.5 4 12" />
                </svg>
              </button>
              <div class="update-actions-right">
                <span v-if="installProgressLabel" class="update-progress">{{ installProgressLabel }}</span>
                <NButton type="primary" size="small" :disabled="updatesStore.working" @click="installUpdate">
                  {{ t('about.updateInstall') }}
                </NButton>
              </div>
            </div>
          </div>
        </SettingRow>
        <SettingRow :label="t('about.updateAutoCheck')" :help="t('about.updateAutoCheckHint')">
          <NSwitch v-model:value="autoCheckUpdates" />
        </SettingRow>
      </template>
    </SettingsSection>

    <SettingsSection :title="t('about.buildInfo')">
      <SettingRow :label="t('about.version')"><span class="build-value">{{ version }}</span></SettingRow>
      <SettingRow :label="t('about.build')"><span class="build-value">{{ profileLabel }}</span></SettingRow>
      <SettingRow :label="t('about.commit')"><span class="build-value mono">{{ commitLabel }}</span></SettingRow>
      <SettingRow :label="t('about.built')"><span class="build-value">{{ builtAtLabel }}</span></SettingRow>
    </SettingsSection>

    <SettingsSection :title="t('about.diagnostics')">
      <SettingRow :label="t('about.showDiagnostics')" :help="t('about.diagnosticsHint')">
        <NSwitch v-model:value="enableDiagnostics" />
      </SettingRow>
      <SettingRow :label="t('about.logs')" :help="t('about.logsHint')">
        <NButton size="small" @click="openLogsFolder">{{ t('about.openLogs') }}</NButton>
      </SettingRow>
    </SettingsSection>
  </div>
</template>

<style scoped>
.about-hero {
  display: flex;
  align-items: center;
  justify-content: space-between;
  flex-wrap: wrap;
  gap: var(--spacing-md);
  padding: 16px 18px;
  border-radius: var(--radius-lg);
  background: var(--color-bg-secondary);
  border: 1px solid var(--color-border);
}

.about-brand {
  display: flex;
  align-items: center;
  gap: 14px;
  min-width: 0;
}

.about-app-icon {
  width: 46px;
  height: 46px;
  border-radius: 11px;
  flex-shrink: 0;
  box-shadow: var(--shadow-sm);
}

.about-brand-copy {
  display: flex;
  flex-direction: column;
  gap: 2px;
  min-width: 0;
}

.about-title-row {
  display: flex;
  align-items: center;
  gap: 8px;
}

.about-title-row .page-title {
  margin: 0;
  line-height: 1.2;
}

.version-pill {
  padding: 2px 8px;
  border-radius: 999px;
  background: var(--color-bg-tertiary);
  color: var(--color-text-secondary);
  font-size: var(--font-xs);
  font-weight: 500;
  font-variant-numeric: tabular-nums;
  line-height: 1.4;
  user-select: text;
}

.about-tagline {
  margin: 0;
  color: var(--color-text-secondary);
  font-size: var(--font-sm);
  line-height: 1.4;
}

.about-links {
  display: flex;
  align-items: center;
  gap: 8px;
  flex-shrink: 0;
}

.about-link-btn {
  display: inline-flex;
  align-items: center;
  gap: 6px;
  height: 30px;
  padding: 0 11px;
  border-radius: var(--radius-md);
  background: var(--color-bg-tertiary);
  border: 1px solid var(--color-border);
  color: var(--color-text-secondary);
  font-size: var(--font-sm);
  font-weight: 500;
  transition: background-color var(--transition-fast), color var(--transition-fast), border-color var(--transition-fast);
}

.about-link-btn:hover {
  background: var(--color-bg-active);
  color: var(--color-text-primary);
}

.about-link-icon {
  width: 14px;
  height: 14px;
  flex-shrink: 0;
}

.about-link-ext {
  width: 11px;
  height: 11px;
  opacity: 0.65;
  flex-shrink: 0;
}

.build-value {
  color: var(--color-text-secondary);
  font-variant-numeric: tabular-nums;
  user-select: text;
}

.update-error {
  color: var(--color-error);
  user-select: text;
}

.update-body {
  display: flex;
  flex-direction: column;
  gap: 10px;
  width: 100%;
}

.update-notes {
  max-height: 240px;
  overflow-y: auto;
  padding: 12px 14px;
  border-radius: var(--radius-md);
  background: var(--color-bg-tertiary);
  color: var(--color-text-secondary);
  font-size: var(--font-sm);
  line-height: 1.55;
  overflow-wrap: anywhere;
  user-select: text;
}

.update-notes.is-multi {
  max-height: 300px;
  display: flex;
  flex-direction: column;
  gap: 12px;
}

.release-entry + .release-entry {
  padding-top: 12px;
  border-top: 1px solid var(--color-divider);
}

.release-entry-head {
  display: flex;
  align-items: baseline;
  justify-content: space-between;
  gap: 10px;
  margin-bottom: 6px;
}

.release-entry-version {
  font-size: var(--font-sm);
  font-weight: 600;
  color: var(--color-text-primary);
  font-variant-numeric: tabular-nums;
}

.release-entry-date {
  font-size: var(--font-xs);
  color: var(--color-text-tertiary);
  font-variant-numeric: tabular-nums;
}

.release-entry-body :deep(:is(h1, h2, h3, h4, h5, h6)) {
  margin: 10px 0 4px;
  color: var(--color-text-primary);
  font-size: var(--font-sm);
  font-weight: 600;
}

.release-entry-body :deep(p),
.release-entry-body :deep(ul),
.release-entry-body :deep(ol) {
  margin: 6px 0;
}

.release-entry-body :deep(ul),
.release-entry-body :deep(ol) {
  padding-left: 18px;
}

.release-entry-body :deep(li + li) {
  margin-top: 3px;
}

.release-entry-body :deep(strong) {
  color: var(--color-text-primary);
  font-weight: 600;
}

.release-entry-body :deep(code) {
  padding: 1px 4px;
  border-radius: 4px;
  background: var(--color-bg-secondary);
  font-family: var(--font-mono);
  font-size: 0.92em;
}

.release-entry-body :deep(pre) {
  overflow-x: auto;
  white-space: pre;
}

.release-entry-body :deep(pre code) {
  padding: 0;
  background: none;
}

.release-entry-body :deep(a) {
  color: var(--color-accent);
  text-decoration: none;
}

.release-entry-body :deep(a:hover) {
  text-decoration: underline;
}

.release-entry-body :deep(hr) {
  margin: 12px 0;
  border: none;
  border-top: 1px solid var(--color-border);
}

.release-entry-body :deep(blockquote) {
  margin: 6px 0;
  padding-left: 10px;
  border-left: 3px solid var(--color-border);
}

.release-entry-body > :deep(:first-child) {
  margin-top: 0;
}

.release-entry-body > :deep(:last-child) {
  margin-bottom: 0;
}

.update-actions {
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: 12px;
}

.update-actions-right {
  display: flex;
  align-items: center;
  gap: 12px;
}

.update-releases-link {
  display: inline-flex;
  align-items: center;
  gap: 4px;
  color: var(--color-text-secondary);
  font-size: var(--font-xs);
  transition: color var(--transition-fast);
}

.update-releases-link:hover {
  color: var(--color-accent);
}

.update-progress {
  color: var(--color-text-secondary);
  font-variant-numeric: tabular-nums;
}

.build-value.mono {
  font-family: var(--font-mono);
  font-size: var(--font-sm);
}
</style>
