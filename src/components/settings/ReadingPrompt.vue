<script setup lang="ts">
import { computed, ref } from 'vue'
import { NButton } from 'naive-ui'
import { useI18n } from 'vue-i18n'
import { detailMarker, previewSummary, summaryTemplateState, type SummaryDetail } from '../../utils/summaryReading'

const props = defineProps<{
  label: string
  help: string
  defaultText: string
  customized: boolean
  detail?: SummaryDetail
}>()
const value = defineModel<string>({ required: true })
const { t, locale } = useI18n()
const input = ref<HTMLTextAreaElement>()
const preview = ref(false)
const undo = ref<string | null>(null)
const state = computed(() => props.detail ? summaryTemplateState(value.value) : null)
const problem = computed(() => {
  if (state.value === 'empty') return t('reading.promptEmpty')
  if (state.value === 'duplicate') return t('reading.promptDuplicate')
  return ''
})
const display = computed(() => preview.value && props.detail
  ? previewSummary(value.value, locale.value, props.detail)
  : value.value)

function edit(text: string) {
  undo.value = null
  value.value = text
}

function insertMarker() {
  const area = input.value
  if (!area) return
  area.setRangeText(detailMarker, area.selectionStart, area.selectionEnd, 'end')
  edit(area.value)
  area.focus()
}

function reset() {
  preview.value = false
  if (undo.value !== null) {
    edit(undo.value)
  } else {
    undo.value = value.value
    value.value = props.defaultText
  }
}
</script>

<template>
  <details class="reading-prompt" name="reading-prompts" @toggle="preview = false">
    <summary>
      <span>{{ label }}</span>
      <span class="state" :class="{ error: problem }">{{ problem
        ? t('reading.promptInvalid')
        : t(customized ? 'reading.promptCustom' : 'reading.promptDefault') }}</span>
    </summary>
    <div class="toolbar">
      <span>{{ help }}</span>
      <NButton v-if="detail" size="small" :disabled="!!problem" :aria-pressed="preview" @click="preview = !preview">
        {{ t(preview ? 'reading.editPrompt' : 'reading.promptPreview') }}
      </NButton>
    </div>
    <textarea
      ref="input" rows="8" :aria-label="preview ? t('reading.promptPreview') : label"
      :readonly="preview" :aria-invalid="!!problem" :value="display" spellcheck="false"
      @input="edit(($event.target as HTMLTextAreaElement).value)"
    />
    <div class="toolbar">
      <span role="status" class="error">{{ problem }}</span>
      <NButton v-if="state === 'custom' && !preview" text size="small" @click="insertMarker">
        {{ t('reading.insertDetail') }}
      </NButton>
      <NButton size="small" quaternary :disabled="undo === null && !customized" @click="reset">
        {{ t(undo !== null ? 'reading.undoReset' : 'reading.resetPrompt') }}
      </NButton>
    </div>
  </details>
</template>

<style scoped>
.reading-prompt { border-top: 1px solid var(--color-divider); }
summary, .toolbar { display: flex; gap: var(--spacing-sm); align-items: center; }
summary {
  min-height: 42px;
  font-size: var(--font-md);
  color: var(--color-text-primary);
  cursor: pointer;
  list-style: none;
}
summary::-webkit-details-marker { display: none; }
summary::before { content: '›'; font-size: 18px; color: var(--color-text-secondary); }
details[open] > summary::before { transform: rotate(90deg); }
.state { margin-left: auto; }
.state, .toolbar { color: var(--color-text-secondary); font-size: var(--font-sm); }
.toolbar { padding: 4px 0 10px; flex-wrap: wrap; line-height: 1.55; }
.toolbar span { flex: 1; min-width: 130px; }
.error { color: var(--color-error); }
textarea {
  display: block;
  width: 100%;
  box-sizing: border-box;
  font: inherit;
  font-size: var(--font-md);
  line-height: 1.6;
  padding: 8px 10px;
  border: 1px solid var(--color-field-border);
  border-radius: var(--radius-sm);
  background: var(--color-field-bg);
  color: var(--color-text-primary);
  resize: vertical;
  min-height: 100px;
  max-height: 48vh;
  user-select: text;
}
textarea:focus { outline: 1px solid var(--color-accent); }
</style>
