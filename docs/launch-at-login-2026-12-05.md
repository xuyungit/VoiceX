# Launch at login

Settings → General → Startup. Code: `src-tauri/src/autostart/`, `src/views/GeneralSettings.vue`.

## Mechanism

| Platform | Registration | Login launch detected by |
|---|---|---|
| macOS 13+ | `SMAppService.mainApp` — listed under "Open at Login" | `keyAELaunchedAsLogInItem` on the launch Apple event, read in Tauri `setup` |
| Windows | `HKCU\Software\Microsoft\Windows\CurrentVersion\Run\VoiceX` = `"<exe>" --autostart` | the `--autostart` argument |

The main window is created hidden (`tauri.conf.json`) and `setup` shows it unless
this is a login launch, so a login launch never flashes the window.

Nothing is stored in settings: the user can change the state in the OS at any
time, so every status read asks the OS.

## Experiments (macOS 27.2, self-signed "VoiceX Local Code Signing", not notarized)

**SMAppService works without an Apple Developer ID.** A minimal bundle signed
with the local certificate registered from `/tmp`, appeared in BTM as type
`app`, developer "VoiceX", disposition `enabled, allowed`. Removing it from
Login Items with "−" set `status` back to `notFound`. The same register →
`enabled` → unregister → `notRegistered` sequence was repeated through the
Rust `objc2` FFI used in `autostart/macos.rs`.

**A LaunchAgent plist was rejected as the mechanism.** It runs, but BTM lists
it as a `legacy agent` from "Unknown Developer" under "Allow in the
Background". After the user switched it off there, the plist stayed on disk,
`launchctl print-disabled` did not list it, and `launchctl bootstrap` still
returned 0 and ran the job — while BTM kept it `disallowed`. No cheap API
reports the user's choice, so the switch in VoiceX could not be trusted.

## Windows details

Task Manager / Settings → Startup apps switch an entry off by writing a
12-byte value under `…\Explorer\StartupApproved\Run`; an odd first byte means
off. VoiceX reports that as `disabledInSystem`. Turning the switch on in VoiceX
is an explicit choice, so it rewrites the Run entry and deletes the
StartupApproved value. On startup, only official GPUI releases automatically
repair an existing Run entry pointing at another copy of VoiceX. Local dev
and release builds share the daily profile and leave the entry alone unless
the user changes the switch. Lab uses its own entry.

## Not yet verified

- macOS: that a real login launch sets `keyAELaunchedAsLogInItem` for an
  `SMAppService.mainApp` item. Log in with the switch on, then look for
  `Launched at login: true` in `~/Library/Logs/com.voicex.app/voicex.log`.
  If it reads `false`, the window opens at login; nothing else breaks.
- Windows: only type-checked against `x86_64-pc-windows-gnu`; register,
  Startup apps off/on, and a login launch need a run on Windows.
- Dev builds (`target/debug/voicex`) are not an app bundle; SMAppService
  registration is expected to fail there and the error shows under the switch.
