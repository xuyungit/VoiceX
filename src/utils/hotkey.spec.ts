import { formatHotkey } from './hotkey'

export function checkRecordedMacHotkeyLabels() {
  for (const [stored, expected] of [
    ['82|2304|0', 'Option + Command + R'],
    ['63|0|1', 'Fn'],
    ['60|512|0', 'Left Shift + Right Shift'],
    ['56|512|0', 'Right Shift + Left Shift'],
    [`${0x10000 + 122}|512|0`, 'Shift + F1'],
    [`${0x10000 + 123}|4096|0`, 'Control + Left Arrow'],
    [`${0x10000 + 82}|0|0`, 'Keypad 0'],
  ]) {
    if (formatHotkey(stored) !== expected) throw new Error(`Unexpected display for ${stored}`)
  }
}
