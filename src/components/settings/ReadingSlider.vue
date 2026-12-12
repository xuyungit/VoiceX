<script setup lang="ts">
import { NSlider } from 'naive-ui'
import SettingRow from './SettingRow.vue'

defineProps<{ label: string; help?: string; min: number; max: number; step: number }>()
const value = defineModel<number>({ required: true })
</script>

<template>
  <SettingRow :label="label" :help="help">
    <div class="control-group">
      <NSlider v-model:value="value" :min="min" :max="max" :step="step" class="slider" />
      <span class="slider-value"><slot /></span>
    </div>
  </SettingRow>
</template>

<style scoped>
.slider {
  flex: 1;
}

.slider-value {
  width: 56px;
  text-align: right;
  font-size: var(--font-xs);
  color: var(--color-text-secondary);
  font-variant-numeric: tabular-nums;
}
</style>
