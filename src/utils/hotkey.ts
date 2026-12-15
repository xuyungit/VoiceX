import { isMacOS, isWindows } from './platform';
import macHotkeyNames from '../shared/macHotkeyNames.json';

// Platform-specific display names
const ctrlDisplayName = isMacOS ? 'Control' : 'Ctrl';
const altDisplayName = isMacOS ? 'Option' : 'Alt';
const metaDisplayName = isMacOS ? 'Command' : 'Win';

const DIGIT_KEY_CODE_TAG = 0x100;
const MAC_KEY_TAG = 0x10000;
const macKeyNames: Record<number, string> = macHotkeyNames;

// With no saved dictation hotkey the backend listens for its default,
// HotkeyConfiguration::default_primary in crates/voicex-core/src/settings/hotkey.rs:
// Right Command on macOS, Ctrl + Alt + Win + Space elsewhere.
// A Rust test there pins these storage strings.
export const DEFAULT_DICTATION_HOTKEY = isMacOS ? '54|0|0' : '49|6400|0';

/** The dictation hotkey that is actually active: the saved one or the default. */
export function formatDictationHotkey(config: string | null): string {
  return formatHotkey(config ?? DEFAULT_DICTATION_HOTKEY) ?? '';
}

export function formatHotkey(config: string | null): string | null {
  if (!config) return null;
  const parts = config.split('|');
  if (parts.length < 2) return config;

  const storedKeyCode = Number(parts[0]);
  // Match config.rs: old Windows hooks stored the unmapped VK_RWIN (92).
  const keyCode = isWindows && storedKeyCode === 92 ? 54 : storedKeyCode;
  const modifiers = Number(parts[1]);
  const usesFn = parts[2] === '1';
  const segments: string[] = [];
  let mainKey = keyName(keyCode);

  if (usesFn && keyCode !== 63) segments.push('Fn');
  for (const [bit, left, right, name] of [
    [0x1000, 59, 62, ctrlDisplayName], [0x0800, 58, 61, altDisplayName],
    [0x0200, 56, 60, 'Shift'], [0x0100, 55, 54, metaDisplayName],
  ] as const) {
    if (modifiers & bit) {
      const side = keyCode === left ? 'Right ' : keyCode === right ? 'Left ' : '';
      if (keyCode === left) mainKey = `Left ${name}`;
      segments.push(side + name);
    }
  }
  segments.push(mainKey);
  return segments.join(' + ');
}

function keyName(code: number): string {
  if (isMacOS && code === 0) return 'Key 0 (re-record)';
  if (code >= MAC_KEY_TAG && code < 2 * MAC_KEY_TAG) {
    const native = code - MAC_KEY_TAG;
    return macKeyNames[native] ?? `Mac Key ${native}`;
  }
  if (code === 63) return 'Fn';
  if (code === 60) return 'Right Shift';
  if (code === 54) return `Right ${metaDisplayName}`;
  if (code === 62) return `Right ${ctrlDisplayName}`;
  if (code === 49) return 'Space';
  if (code === 36) return 'Return';
  if (code === 48) return 'Tab';
  if (code === 53) return 'Escape';
  if (code === 51) return 'Delete';
  if (code === 55) return metaDisplayName;
  if (code === 58) return altDisplayName;
  if (code === 61) return `Right ${altDisplayName}`;
  if (code === 59) return ctrlDisplayName;
  if (code === 56) return 'Shift';
  if (code >= 65 && code <= 90) return String.fromCharCode(code);
  // Digits are tagged ASCII: plain 48..57 belongs to the special keys above
  // (the key code space is laid out in crates/voicex-core/src/settings/hotkey.rs).
  const digit = code - DIGIT_KEY_CODE_TAG;
  if (digit >= 48 && digit <= 57) return String.fromCharCode(digit);
  if (isMacOS && macKeyNames[code]) return macKeyNames[code];
  return `Key ${code}`;
}

