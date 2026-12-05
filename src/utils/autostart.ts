// Launch at login is decided by the OS and the user can change it there, so
// the UI never stores a preference: it renders the state the backend read.

export type AutostartState =
  | 'enabled'
  | 'disabled'
  | 'requiresApproval'
  | 'disabledInSystem'
  | 'unsupported'

export interface AutostartNotice {
  messageKey: string
  settingsLabelKey: string | null
}

export function isAutostartEnabled(state: AutostartState | null): boolean {
  return state === 'enabled'
}

/// The switch itself cannot fix these: macOS waits for the user in Login
/// Items, and older macOS has no SMAppService. Windows' Startup apps switch
/// is different — writing the Run entry from VoiceX turns it back on.
export function isAutostartSwitchDisabled(state: AutostartState | null): boolean {
  return state === 'requiresApproval' || state === 'unsupported'
}

export function autostartNotice(state: AutostartState | null): AutostartNotice | null {
  switch (state) {
    case 'requiresApproval':
      return { messageKey: 'general.requiresApprovalMac', settingsLabelKey: 'general.openLoginItemsMac' }
    case 'disabledInSystem':
      return { messageKey: 'general.disabledInSystemWindows', settingsLabelKey: null }
    case 'unsupported':
      return { messageKey: 'general.unsupportedMac', settingsLabelKey: null }
    default:
      return null
  }
}
