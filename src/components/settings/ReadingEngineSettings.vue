<script setup lang="ts">
import { computed, onBeforeUnmount, onMounted, ref, watch } from 'vue'
import { invoke } from '@tauri-apps/api/core'
import { listen, type UnlistenFn } from '@tauri-apps/api/event'
import { NButton, NInput, NSelect, NSwitch } from 'naive-ui'
import { useI18n } from 'vue-i18n'
import { useSetting, useSettingsStore } from '../../stores/settings'
import { isMacOS } from '../../utils/platform'
import { aliyunModelSpec, buildAliyunModelOptions, buildTtsProviderOptions, seedTtsModels, TTS_API_KEYS } from '../../utils/ttsOptions'
import type { ReadingVoices } from '../../utils/readingVoices'
import SettingsSection from './SettingsSection.vue'
import SettingRow from './SettingRow.vue'
import HelpTip from './HelpTip.vue'
import ReadingSlider from './ReadingSlider.vue'
import ReadingVoicePicker from './ReadingVoicePicker.vue'

const props = defineProps<{ voiceList: ReadingVoices }>()
const { source, controls, readingVoice, isEdge, isSeed3, isCloud, error: voicesError, unavailable } = props.voiceList
const { t } = useI18n()
const settingsStore = useSettingsStore()
const ttsProviderType = useSetting('ttsProviderType')
const providerOptions = computed(() => buildTtsProviderOptions(t, isMacOS, ttsProviderType.value))
const credential = computed(() => TTS_API_KEYS[ttsProviderType.value])
const volcTtsModel = useSetting('volcTtsModel')
const volcTtsPitchV3 = useSetting('volcTtsPitchV3')
const volcTtsInstructionV3 = useSetting('volcTtsInstructionV3')
const aliyunTtsModel = useSetting('aliyunTtsModel')
const aliyunModelOptions = computed(() => buildAliyunModelOptions(t))
const aliyunTtsInstruction = useSetting('aliyunTtsInstruction')
const mimoTtsInstruction = useSetting('mimoTtsInstruction')
const azureTtsRegion = useSetting('azureTtsRegion')
const captionsEnabled = useSetting('ttsCaptionsEnabled')

// The default system voice uses 'say', which has no pitch or volume controls.
const isSystemDefaultVoice = computed(() => !isCloud.value && !readingVoice.value)
const DEFAULT_RATE = 0.5 // The 1x mark on the stored 0..1 scale.
const rateMultiplier = computed({
  get: () => {
    const key = controls.value.rate
    return key && round2(settingsStore.settings[key] / DEFAULT_RATE)
  },
  set: (value: number) => {
    const key = controls.value.rate
    if (key) settingsStore.updateSetting(key, clamp(value * DEFAULT_RATE, 0, 1))
  }
})

const volumePercent = computed({
  get: () => Math.round(settingsStore.settings[controls.value.volume] * 100),
  set: (value: number) => settingsStore.updateSetting(controls.value.volume, clamp(value / 100, 0, 1))
})

const edgePitchHz = computed({
  get: () => settingsStore.settings.edgeTtsPitchHz,
  set: (value: number) => settingsStore.updateSetting('edgeTtsPitchHz', Math.round(clamp(value, -100, 100)))
})

// Compact system voices use a multiplier; Edge uses a separate Hz offset.
const pitchMultiplier = computed({
  get: () => round2(settingsStore.settings.systemTtsPitch),
  set: (value: number) => settingsStore.updateSetting('systemTtsPitch', clamp(value, 0.5, 2))
})

function clamp(value: number, min: number, max: number) {
  return Math.min(max, Math.max(min, value))
}

function round2(value: number) {
  return Math.round(value * 100) / 100
}

const previewLoading = ref(false)
const previewError = ref('')
const previewSpeaking = ref(false)
const unlistenPreviewEnded = ref<UnlistenFn>()
let disposed = false

// Stop the current preview before the voice list requests the next engine.
watch(source, () => {
  if (previewSpeaking.value) void stopPreview()
  if (unlistenPreviewEnded.value) previewError.value = ''
}, { flush: 'sync' })

async function togglePreview() {
  if (previewSpeaking.value) {
    await stopPreview()
    return
  }

  const engine = source.value
  previewLoading.value = true
  previewSpeaking.value = true
  previewError.value = ''
  try {
    // The backend reads the voice parameters from the store, so the debounced
    // save has to land before the preview starts or it auditions stale values.
    await settingsStore.forceSaveSettings()
    // A save can finish after navigation or an engine switch.
    if (disposed || !previewSpeaking.value) return
    await invoke('preview_tts', { text: t('reading.previewText') })
  } catch (error) {
    if (disposed || source.value !== engine) return
    const message = error instanceof Error ? error.message : String(error)
    previewError.value = message === 'tts_busy' ? t('reading.previewBusy') : message
    previewSpeaking.value = false
  } finally {
    previewLoading.value = false
  }
}

async function stopPreview() {
  // Cleared here rather than waiting for the event: the button must respond to
  // the click, not to the round trip.
  previewSpeaking.value = false
  try {
    await invoke('stop_tts')
  } catch (error) {
    console.error('Failed to stop speech', error)
  }
}

onMounted(async () => {
  try {
    const stop = await listen<string | null>('tts:preview_ended', (event) => {
      previewSpeaking.value = false
      if (event.payload) previewError.value = event.payload
    })
    if (disposed) stop()
    else unlistenPreviewEnded.value = stop
  } catch (error) {
    previewError.value = error instanceof Error ? error.message : String(error)
  }
})

onBeforeUnmount(() => {
  disposed = true
  unlistenPreviewEnded.value?.()
})
</script>

<template>
  <SettingsSection :title="t('reading.provider')" :help="t('reading.providerSub')">
    <SettingRow :label="t('reading.ttsProvider')">
      <NSelect
        v-model:value="ttsProviderType"
        :options="providerOptions"
        :aria-label="t('reading.ttsProvider')"
        size="small"
      />
    </SettingRow>

    <div v-if="unavailable" class="settings-callout">
      {{ t('reading.systemVoiceUnsupported') }}
    </div>

    <SettingRow v-if="isEdge" :label="t('reading.edgeConnection')" :help="t('reading.edgeConnectionNote')" />

    <SettingRow v-if="ttsProviderType === 'volcengine'" :label="t('reading.volcModel')" :help="t('reading.volcModelNote')">
      <NSelect
        v-model:value="volcTtsModel"
        :options="seedTtsModels"
        :aria-label="t('reading.volcModel')"
        size="small"
      />
    </SettingRow>

    <SettingRow v-if="credential" :key="credential.field" :label="t(credential.label)" :help="t(credential.help)">
      <NInput
        :value="settingsStore.settings[credential.field]"
        type="password"
        show-password-on="click"
        size="small"
        :placeholder="credential.placeholder ? t(credential.placeholder) : 'sk-...'"
        @update:value="settingsStore.updateSetting(credential.field, $event)"
      />
    </SettingRow>

    <SettingRow v-if="isSeed3" :label="t('reading.volcStyle')" :help="t('reading.volcStyleNote')">
      <NInput v-model:value="volcTtsInstructionV3" size="small" />
    </SettingRow>

    <template v-if="ttsProviderType === 'aliyun'">
      <SettingRow :label="t('reading.aliyunModel')" :help="t('reading.aliyunModelNote')">
        <NSelect
          v-model:value="aliyunTtsModel"
          :options="aliyunModelOptions"
          size="small"
        />
      </SettingRow>
      <SettingRow v-if="aliyunModelSpec(aliyunTtsModel).instruction" :label="t('reading.aliyunInstruction')" :help="t('reading.aliyunInstructionNote')">
        <NInput
          v-model:value="aliyunTtsInstruction"
          size="small"
          :placeholder="t('reading.aliyunInstructionPlaceholder')"
        />
      </SettingRow>
    </template>

    <SettingRow v-if="ttsProviderType === 'mimo'" :label="t('reading.mimoInstruction')" :help="t('reading.mimoInstructionNote')">
      <NInput
        v-model:value="mimoTtsInstruction"
        size="small"
        :placeholder="t('reading.mimoInstructionPlaceholder')"
      />
    </SettingRow>

    <SettingRow v-if="ttsProviderType === 'azure'" :label="t('reading.azureRegion')" :help="t('reading.azureRegionNote')">
      <NInput v-model:value="azureTtsRegion" size="small" placeholder="eastus" />
    </SettingRow>

    <template v-if="!unavailable">
      <h3 class="settings-subhead">
        <span>{{ t('reading.voice') }}</span>
        <HelpTip :text="t('reading.voiceSub')" />
      </h3>

      <ReadingVoicePicker :list="voiceList" />

      <div v-if="voicesError" class="settings-callout is-error">
        {{ t('reading.voiceLoadFailed') }} — {{ voicesError }}
      </div>

      <ReadingSlider v-if="rateMultiplier !== null" v-model="rateMultiplier"
        :label="t('reading.rate')" :min="0.5" :max="2" :step="0.05">
        {{ rateMultiplier.toFixed(2) }}x
      </ReadingSlider>
      <ReadingSlider v-if="!isCloud && !isSystemDefaultVoice" v-model="pitchMultiplier"
        :label="t('reading.pitch')" :min="0.5" :max="2" :step="0.05">
        {{ pitchMultiplier.toFixed(2) }}x
      </ReadingSlider>
      <ReadingSlider v-else-if="isSeed3" v-model="volcTtsPitchV3"
        :label="t('reading.pitch')" :min="-12" :max="12" :step="1">
        {{ volcTtsPitchV3 > 0 ? '+' : '' }}{{ volcTtsPitchV3 }}
      </ReadingSlider>
      <ReadingSlider v-else-if="isEdge" v-model="edgePitchHz"
        :label="t('reading.pitch')" :help="t('reading.edgePitchNote')" :min="-100" :max="100" :step="5">
        {{ edgePitchHz > 0 ? '+' : '' }}{{ edgePitchHz }} Hz
      </ReadingSlider>
      <ReadingSlider v-if="!isSystemDefaultVoice" v-model="volumePercent"
        :label="t('reading.volume')" :help="isCloud ? t('reading.volumeCloudNote') : undefined" :min="0" :max="100" :step="5">
        {{ volumePercent }}%
      </ReadingSlider>

      <SettingRow :label="t('reading.preview')" :help="t('reading.previewNote')">
        <NButton
          :loading="previewLoading"
          :disabled="settingsStore.isLoading || !unlistenPreviewEnded"
          :type="previewSpeaking ? 'default' : 'primary'"
          secondary
          size="small"
          @click="togglePreview"
        >
          {{ previewSpeaking ? t('reading.previewStop') : t('reading.preview') }}
        </NButton>
      </SettingRow>

      <div v-if="previewError" class="settings-callout is-error">
        {{ t('reading.previewFailed') }} — {{ previewError }}
      </div>
    </template>
    <SettingRow :label="t('reading.captions')" :help="t(isEdge ? 'reading.edgeCaptionsNote' : 'reading.captionsNote')">
      <NSwitch v-model:value="captionsEnabled" />
    </SettingRow>
  </SettingsSection>
</template>

<style scoped>
.settings-subhead {
  display: flex;
  align-items: center;
  gap: 6px;
}
</style>
