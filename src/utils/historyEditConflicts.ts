import { ref } from 'vue'
import { invoke } from '@tauri-apps/api/core'
import type { HistoryRecord } from '../stores/history'

interface EditConflictAlternative {
  editId: string
  editedAt: string
  finalText: string | null
}

// Each mounted detail owns its requests, even if a previous edit is still saving.
export function useHistoryEditConflicts(record: HistoryRecord) {
  const alternatives = ref<EditConflictAlternative[]>([])
  const resolving = ref(false)

  if (record.hasEditConflict) {
    void invoke<EditConflictAlternative[]>('sync_v2_list_edit_conflicts', { recordId: record.id })
      .then(list => { alternatives.value = list })
      .catch(err => console.error('Failed to load edit conflicts:', err))
  }

  async function resolve(chosenText: string | null) {
    if (resolving.value) return false
    resolving.value = true
    try {
      const parents = new Set(record.activeEditId ? [record.activeEditId] : [])
      for (const alt of alternatives.value) parents.add(alt.editId)
      await invoke('sync_v2_resolve_edit_conflict', {
        recordId: record.id,
        chosenText,
        expectedParentEditIds: [...parents],
      })
      record.hasEditConflict = false
      record.editedText = chosenText === record.text ? null : chosenText
      alternatives.value = []
      return true
    } finally {
      resolving.value = false
    }
  }

  return { alternatives, resolving, resolve }
}
