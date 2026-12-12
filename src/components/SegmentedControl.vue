<script setup lang="ts" generic="T extends string">
const props = defineProps<{
  modelValue: T
  options: ReadonlyArray<{ value: T; label: string }>
  label: string
  /** Tabs replace the content of a named panel. Other groups select one value. */
  panelId?: string
}>()
const emit = defineEmits<{ 'update:modelValue': [value: T] }>()

function navigate(event: KeyboardEvent, index: number) {
  if (event.altKey || event.ctrlKey || event.metaKey || event.shiftKey || event.isComposing) return
  const count = props.options.length
  let next: number
  switch (event.key) {
    case 'Home': next = 0; break
    case 'End': next = count - 1; break
    case 'ArrowLeft': next = (index + count - 1) % count; break
    case 'ArrowRight': next = (index + 1) % count; break
    case 'ArrowUp':
    case 'ArrowDown':
      if (props.panelId) return
      next = (index + (event.key === 'ArrowUp' ? count - 1 : 1)) % count
      break
    default: return
  }
  event.preventDefault()
  const group = (event.currentTarget as HTMLButtonElement).parentElement!
  const target = group.children[next] as HTMLButtonElement
  target.focus()
  if (next !== index) emit('update:modelValue', props.options[next].value)
}
</script>

<template>
  <div class="segmented-control" :role="panelId ? 'tablist' : 'radiogroup'" :aria-label="label">
    <button
      v-for="(option, index) in options"
      :id="panelId && panelId + '-' + option.value"
      :key="option.value"
      type="button"
      class="segmented-item"
      :class="{ active: option.value === modelValue }"
      :role="panelId ? 'tab' : 'radio'"
      :aria-controls="panelId"
      :aria-selected="panelId ? option.value === modelValue : undefined"
      :aria-checked="panelId ? undefined : option.value === modelValue"
      :tabindex="option.value === modelValue ? 0 : -1"
      @click="emit('update:modelValue', option.value)"
      @keydown="navigate($event, index)"
    >
      {{ option.label }}
    </button>
  </div>
</template>

<style scoped>
.segmented-control {
  display: inline-flex;
  padding: 2px;
  border-radius: var(--radius-md);
  background: var(--color-bg-secondary);
  border: 1px solid var(--color-border);
  gap: 2px;
}

.segmented-item {
  padding: 4px 12px;
  border-radius: 6px;
  font-size: var(--font-sm);
  font-weight: 500;
  color: var(--color-text-secondary);
  transition: background-color var(--transition-fast), color var(--transition-fast);
}

.compact .segmented-item {
  padding: 3px 9px;
  font-size: var(--font-xs);
}

.segmented-item:hover {
  color: var(--color-text-primary);
}

.segmented-item.active {
  background: var(--color-bg-tertiary);
  color: var(--color-text-primary);
}

.language-switcher {
  padding: 0;
  border: none;
  background: transparent;
}

.language-switcher .segmented-item {
  height: 24px;
  padding: 0 8px;
  border-radius: 5px;
  font-weight: inherit;
}

.language-switcher .segmented-item:not(:hover, .active) {
  color: var(--color-text-tertiary);
}

.language-switcher .active {
  background: var(--sidebar-item-active);
}

.mode-switch {
  border-radius: 8px;
  background: var(--color-bg-tertiary);
}

.mode-switch .segmented-item {
  padding: 4px 10px;
  font-size: var(--font-xs);
  transition-duration: 0.15s;
}

.mode-switch .active {
  background: var(--color-bg-primary);
  box-shadow: 0 1px 2px rgba(0, 0, 0, 0.08);
}
</style>
