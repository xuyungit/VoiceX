<script setup lang="ts">
import { computed, watch } from 'vue'
import { NButton, useMessage } from 'naive-ui'
import { useI18n } from 'vue-i18n'
import { useHotkeyRecording } from '../../utils/hotkeyRecording'

const props = defineProps<{
  value: string
  apply: (storage: string | null) => Promise<void>
  empty?: boolean
  clearable?: boolean
  clearLabel?: string
  recordDisabled?: boolean
}>()
const { t } = useI18n()
const message = useMessage()
function reportError(error: unknown) {
  console.error('Hotkey change failed', error)
  message.error(t('input.hotkeyChangeFailed'))
}

const { busy, recording, record, cancel } = useHotkeyRecording(value => props.apply(value), reportError)
const label = computed(() => recording.value ? t('input.pressHotkey') : props.value)
watch(() => props.recordDisabled, disabled => {
  if (disabled) cancel()
})
</script>

<template>
  <div class="hotkey-field" :class="{ recording, empty: empty || recording }">
    <span class="hotkey-value" :title="label">{{ label }}</span>
    <button
      v-if="clearable && !recording"
      type="button"
      class="hotkey-clear"
      :title="clearLabel ?? t('input.clear')"
      :aria-label="clearLabel ?? t('input.clear')"
      :disabled="busy"
      @click="apply(null).catch(reportError)"
    >
      <svg viewBox="0 0 16 16" width="10" height="10" aria-hidden="true">
        <path d="M4 4l8 8M12 4l-8 8" stroke="currentColor" stroke-width="1.6" stroke-linecap="round" />
      </svg>
    </button>
  </div>
  <NButton v-if="recording" size="small" @click="cancel">{{ t('common.cancel') }}</NButton>
  <NButton v-else :disabled="busy || recordDisabled" size="small" @click="record">
    {{ t('input.record') }}
  </NButton>
</template>

<style scoped>
.hotkey-field {
  flex: 1;
  min-width: 0;
  height: 28px;
  display: flex;
  align-items: center;
  gap: 6px;
  padding: 0 6px 0 10px;
  border-radius: var(--radius-sm);
  border: 1px solid var(--color-field-border);
  background: var(--color-field-bg);
  transition: border-color var(--transition-fast), box-shadow var(--transition-fast);
}

.hotkey-field.recording {
  border-color: var(--color-accent);
  box-shadow: 0 0 0 2px var(--color-accent-light);
}

.hotkey-value {
  flex: 1;
  min-width: 0;
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
  font-size: var(--font-md);
  color: var(--color-text-primary);
}

.hotkey-field.empty .hotkey-value {
  color: var(--color-text-tertiary);
}

.hotkey-clear {
  display: inline-flex;
  align-items: center;
  justify-content: center;
  width: 18px;
  height: 18px;
  flex: 0 0 auto;
  border-radius: 50%;
  color: var(--color-text-tertiary);
  transition: color var(--transition-fast), background var(--transition-fast);
}

.hotkey-clear:hover:not(:disabled) {
  color: var(--color-text-primary);
  background: var(--color-bg-hover);
}
</style>
