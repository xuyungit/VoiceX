import {
  autostartNotice,
  isAutostartEnabled,
  isAutostartSwitchDisabled,
  type AutostartState,
} from './autostart'

export function checkAutostartStateMapping() {
  if (!isAutostartEnabled('enabled')) throw new Error('enabled must read as on')
  for (const state of ['disabled', 'requiresApproval', 'disabledInSystem', 'unsupported'] as AutostartState[]) {
    if (isAutostartEnabled(state)) throw new Error(`${state} must not read as on`)
  }
  if (isAutostartEnabled(null)) throw new Error('an unread status must not read as on')
}

export function checkAutostartNotices() {
  const approval = autostartNotice('requiresApproval')
  if (approval?.messageKey !== 'general.requiresApprovalMac') {
    throw new Error('requiresApproval must explain the Login Items approval')
  }
  if (approval.settingsLabelKey !== 'general.openLoginItemsMac') {
    throw new Error('requiresApproval must link to Login Items')
  }

  const systemOff = autostartNotice('disabledInSystem')
  if (systemOff?.messageKey !== 'general.disabledInSystemWindows') {
    throw new Error('disabledInSystem must explain the Startup apps switch')
  }
  // Turning the switch on rewrites the Run entry and clears that switch, so
  // there is nothing for the user to fix elsewhere.
  if (systemOff.settingsLabelKey !== null) {
    throw new Error('disabledInSystem must not send the user to Startup apps')
  }

  if (autostartNotice('unsupported')?.settingsLabelKey !== null) {
    throw new Error('unsupported must not offer a settings link')
  }
  for (const state of ['enabled', 'disabled', null] as const) {
    if (autostartNotice(state) !== null) throw new Error(`${state} must not show a notice`)
  }
}

export function checkAutostartSwitchEditable() {
  if (isAutostartSwitchDisabled('enabled') || isAutostartSwitchDisabled('disabled')) {
    throw new Error('a settled state must leave the switch editable')
  }
  if (isAutostartSwitchDisabled('disabledInSystem')) {
    throw new Error('the Windows Startup apps switch must remain fixable from VoiceX')
  }
  for (const state of ['requiresApproval', 'unsupported'] as AutostartState[]) {
    if (!isAutostartSwitchDisabled(state)) throw new Error(`${state} must disable the switch`)
  }
}
