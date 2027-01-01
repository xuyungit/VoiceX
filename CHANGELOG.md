# Changelog

All notable changes to this project will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/), and this project adheres to [Semantic Versioning](https://semver.org/).

## [0.26.1] - 2027-01-01

### Fixed

- On macOS, VoiceX could crash when saving settings after loading a local engine, including when switching voices after reading with NeuTTS. VoiceX moves existing models and runtimes out of the database directory on upgrade so they can be reused without downloading them again.

### Changed

- Speech recognition, language model and reading menus now show configured connections that support the selected task. The menus update as connections change and list local engines once a model or voice is installed. You can still add connections and manage local models from the menus.

## [0.26.0] - 2027-01-01

### Added

- **Models & Services** brings cloud connections and local model downloads together. Assign a connection and model to each task, or reuse one connection across tasks.
- **History** lets you choose the speech service, recognition model and optional correction or translation model for a single re-transcription without changing your defaults.
- **Offline speech** now includes NeuTTS Mini 1 for reading on Apple Silicon and compatible Windows x64 PCs. Apple Silicon Macs running macOS 15 or later also support streaming Qwen3-ASR and Qwen3-TTS (0.6B and 1.7B) with MLX.
- **Cloud speech** adds AssemblyAI and Deepgram recognition and reading, plus OpenAI Realtime and Gemini 3.8 voices for reading and MP3 export. Deepgram Nova-3 and Soniox offer language hint pickers.
- **Intel Macs** now have a separate installer and signed updates. Local recognition runs on the CPU with transcribe.cpp.

### Changed

- Reading captions follow playback on supported engines and split long sentences into phrases. Spoken summaries are less likely to add introductions or commentary.
- The dictation overlay keeps the latest text visible when long transcripts overflow.

### Fixed

- Recording can recover from more microphone startup failures. VoiceX temporarily uses the system default when a selected microphone is disconnected and switches back on the next recording after reconnection.
- On macOS, typing mode pastes multiline results in one operation to keep paragraphs in order.
- Edit tracking ignores cleared text and avoids attributing unrelated changes to a dictation. Streaming Qwen and Volcengine recognition preserve confirmed text when partial results change.

## [0.25.3] - 2026-12-25

### Fixed

- Clicking a voice language, voice, or translation voice now applies the selection, including after a search.
- Windows starts recording faster on devices that are slow to enumerate audio formats. VoiceX also compensates for a silent channel on stereo microphones.
- The recording cue is less likely to be cut off. Muting output during recording suppresses the cue without changing the saved preference.
- ElevenLabs realtime recognition reports an interrupted connection when it closes before the final transcript arrives.

### Changed

- Spoken summaries default to the app language, independently of translation reading. Choose the source language to keep reading short, plain passages directly, or select a fixed language.
- The recording cue defaults to off for new users. Existing preferences are preserved.
- Volcengine two-pass and batch recognition can send up to 5,000 hotwords. Existing profiles keep the 100-entry limit until enabled. The dictionary shows how many entries will be skipped.
- Gemini realtime recognition defaults to Transcribe Live 1 and preserves existing model selections.
- Sync skips redundant downloads and checks less often while idle with a live connection. Changes and reconnects still trigger sync.

## [0.25.2] - 2026-12-23

### Changed

- Settings highlight the active speech recognition, language model, or text-to-speech service and keep it active while you configure another one.
- Windows dictation and reading overlays use the system UI font.

### Fixed

- On macOS, F1–F12 shortcuts work across built-in and external keyboards, including shortcuts previously recorded with Fn.
- Windows tracks corrections to dictated text more reliably in native and Chromium-based editors, including quick edits before the field is cleared.
- In Windows Remote Desktop sessions, VoiceX can type short, single-line text into local apps when it cannot safely back up the clipboard.

## [0.25.1] - 2026-12-22

### Changed

- Soniox streams compressed Ogg Opus audio to its official endpoint. History retries allow more time for the service to finish processing long recordings.
- Qwen batch recognition and post-recording refinement default to Audio 3.1. New history records use consistent model names, and incoming usage statistics combine known legacy names.

### Fixed

- Windows dictation can paste into the target when the clipboard is empty and has no sequence number. Binding Alt or Win on its own also masks the menu shortcut, including when using Windows Remote Desktop.
- Post-edit tracking discards superseded corrections after undo or replacement and reduces unnecessary reads and macOS wakeups. The edit list hides automatic changes limited to surrounding whitespace or a final period while preserving the final text in History.
- History search accepts long text and large numbers of keywords without hitting SQLite pattern or expression limits.

## [0.25.0] - 2026-12-19

### Added

- **Cross-platform local streaming ASR with X-ASR.** Added **X-ASR (local streaming)** for Apple Silicon macOS and Windows x64. Recognizes Chinese and English with punctuation, downloads the model and runtime on demand, streams live text as you speak, supports local hotword boosting, and lets you configure idle auto-unload timing.
- **Configurable idle unloading for Local ASR (`transcribe.cpp`).** Choose when idle `transcribe.cpp` models unload from memory (1, 5, 15, or 30 minutes, 1 hour, or **Keep loaded**), with a new 5-minute default.
- **Model-aware language selection for Cohere ASR.** Available languages now match the selected Cohere model, supporting 14 selectable languages and automatic language detection on `cohere-transcribe-2.0` and `cohere-transcribe-2.0-nano`.
- **History scrolling controls.** Added an auto-hiding scrollbar and a smooth **Back to latest** button to the History list.

### Changed

- **More efficient compressed audio uploads across cloud ASR engines.**
  - Batch recognition and post-recording refinement for Qwen, Google Gemini, Cohere, OpenAI, ElevenLabs, StepAudio, and DeepSeek now reuse compressed local Opus recordings instead of re-encoding WAV.
  - Volcengine (Doubao) and official Qwen realtime models now stream compressed Opus audio, reducing upload bandwidth.
  - Google Gemini `gemini-transcribe-1` sends shorter recordings inline with the request to avoid an extra upload round-trip, while keeping file uploads for larger recordings.
  - Xiaomi MiMo now uses compressed MP3 uploads on Windows as well as macOS, keeping longer recordings well within size limits.
  - Re-transcribing from History with a final refinement model skips the separate realtime pass and sends the recording directly to the final model.
- **Tencent Cloud ASR upgraded to stable Hunyuan ASR 3.0 (`Hy-ASR`).** Switched the default from `Hy-ASR-3.0-preview` to `Hy-ASR` (migrating saved preview selections automatically while preserving `16k_zh_en_2.0`) and raised the Hunyuan hotword limit from 100 to 128.
- **Simplified Qwen ASR settings.** Consolidated recognition setup into three clear modes (**Realtime recognition**, **Realtime + final refinement**, and **After-recording recognition**) and grouped extra options under **Advanced settings**.
- **Improved hotkey conflict detection and Windows shortcut capture.** Displayed conflicts inline, prevented duplicate bindings while keeping advisory warnings optional, and expanded Windows shortcut capture to support navigation and punctuation keys with left/right modifier labels.
- **Reduced duplicate Gemini Live interim updates** to avoid redundant transcript refreshes during streaming.

### Fixed

- **Dropdown alignment and dismissal.** Aligned fixed dropdowns with the selected row without clipping near window edges, revealed the saved choice on open, separated hover highlights from committed selections, unified single-line highlighting across fixed and searchable lists, and closed menus consistently on a second click or window resize.
- **History list and remote desktop scrolling.** Kept scroll positions steady across pagination and dynamic row height changes, kept menu navigation local, and kept the **Back to latest** animation working in Windows remote desktop sessions.
- **Windows main window placement.** Restored proper initial placement and work-area fitting the first time a tray-hidden Windows main window is shown, while preserving user-resized dimensions on later restores.
- **Hotkey capture and protection.** Prevented binding global platform copy/paste shortcuts (`Cmd+C`/`V` on macOS, `Ctrl+C`/`V` on Windows), kept active shortcuts working during conflict review, distinguished ambiguous macOS `Fn` shortcuts, ignored VoiceX's own simulated keystrokes, preserved Windows chord modifiers, and saved replacement shortcuts together with enabling the requested reading mode on retry.
- **X-ASR stability and download recovery.** Queued overlapping local recognition requests cleanly, improved cancellation and idle-unload handling, and improved recovery when a model download or installation is interrupted.
- **Audio tail, ASR settings, and LLM fixes.** Fixed occasional clipping at the end of Xiaomi MiMo MP3 uploads; allowed switching away from an incomplete ASR provider configuration without entering credentials first; defaulted `gemini-helium` / `gemini-4-helium` to minimal thinking while supporting all reasoning effort levels; and fixed desktop library test compilation on Linux.

## [0.24.0] - 2026-12-16

### Changed

- **Lower CPU and memory use with GPUI.** VoiceX now renders its desktop interface and overlays natively in Rust with GPUI, replacing Tauri and WebView. In our tests on one Mac and one Windows PC, **average CPU and memory use each fell by more than 50%** during both live dictation and reading aloud. Live dictation used about 59% less CPU on both machines.

  We compared the first 40 seconds of each task on the same device using 0.23.1 and GPUI build `28fc637`. Measurements included WebView helper processes. Memory means physical footprint on macOS and private committed memory on Windows. Results vary with hardware, workload and cached models.

- Preview the Classic and Enhanced overlays under **General → Overlay** without recording or typing into another app. The Enhanced waveform shows your microphone level and turns gold during translation.
- With **Include recent input history** enabled, VoiceX asks the correction model to use earlier text to resolve names and homophones while avoiding earlier headings, prefixes, suffixes and formatting.
- Fetch available Azure voices for your region and custom Alibaba Cloud voices for the selected model. VoiceX caches these lists and the Edge voice list for 24 hours across restarts. You can still select a cached voice during background refreshes.
- VoiceX warns about detectable conflicts with system or registered shortcuts when you set a hotkey. Dictation defaults to F8 if no hotkey is saved.
- Optimized release builds and installer compression on macOS and Windows to reduce download size.

### Fixed

- Type long, multi-paragraph text in supported local macOS apps without sending a Return keystroke for each line break. On Windows, retry clipboard reads when another app is still preparing the data and wait for clipboard readers before pasting.
- Resample speech to match the active output device, improving playback compatibility across headphones and speakers.
- Keep verified updates available for offline installation when the next release is still waiting for a package for this platform.

## [0.23.1] - 2026-12-14

### Fixed

- Prevent the Windows dictation overlay from taking keyboard focus from the target app, even when the main VoiceX window is hidden.
- Fix a Windows clipboard backup error that could block automatic paste after copying plain text. VoiceX now skips an empty `EnterpriseDataProtectionId` marker when Windows reports no error and retains the existing checks for unreadable data.

## [0.23.0] - 2026-12-13

### Added

- Add **Summary reading** for selected text and clipboard content, reusing the existing reading controls with customizable summary prompts, detail levels, clear playback captions, and per-device usage tracking.

### Changed

- Retire legacy Sync v1 (keeping device history and statistics on Sync v2) and remove Volcengine online vocabulary management while retaining inline dictionary hints.
- Broadly streamline internal ASR, TTS, local model, settings, and storage code paths alongside general performance improvements across audio resampling, HUD updates, history persistence, overview loading, and HTTP client reuse.

### Fixed

- **Dictation, audio & text injection**: Improve reliability across recording, transcription cancellation, HUD phase recovery, Windows 24-bit microphone capture, and macOS/Windows clipboard protection against stale restores or accidental overwrites.
- **Reading, sync & updater**: Fix TTS engine switching, cancellation, and preview races; harden Sync v2 status and batch acknowledgement handling; and fix updater mirror checks when a platform package is not yet published.
- **Settings, UI & logging**: Eliminate main-thread blocking when opening General settings, improve hotkey capture isolation, IME-safe history search, and Overview stats refreshes, and keep sensitive dictation data out of default logs.

## [0.22.3] - 2026-12-11

### Added

- Add `gemini-transcribe-1` (after-recording) and `gemini-transcribe-live-1` (realtime, with hotword support) presets for Google Gemini speech recognition.
- Add a post-recording refinement (`refining`) state with a cruising horizon indicator to the streaming dictation HUD so post-recording cleanup and correction remain visually legible without hiding transcript previews.

### Fixed

- Initialize the shared `rustls` `ring` crypto provider before creating HTTPS clients so in-app update checks and local ASR model downloads work reliably regardless of initialization order.
- Host the macOS dictation HUD in a non-activating `NSPanel` with resilient Space recovery, keep the Accessory activation policy so the menu bar tray menu stays accessible across full-screen Spaces, and open the main window on the currently active desktop or full-screen Space instead of jumping back to the launch Space.
- Prevent macOS remote-clipboard focus round-trips from blocking the AppKit main thread or racing with app switches, avoiding timed-out bounces and accidental `Cmd+V` pastes into VoiceX while hardening pre-paste target and clipboard ownership checks.

## [0.22.2] - 2026-12-11

### Added

- Merge cross-version localized release notes in the About page and updater view so skipping multiple versions displays combined changes in the active UI language, alongside a refreshed About page layout.

### Changed

- Default new Qwen LLM configurations to `qwen4-35b-a3b` via the shared LLM model defaults.
- Improve startup performance: defer HUD pre-creation until after the main window renders (keeping direct warmup on login launch) with non-blocking HUD display, version SQLite migrations via `PRAGMA user_version` for a zero-write startup fast path, and replace startup `reg.exe` / `ioreg` subprocesses with native Win32 and macOS IOKit lookups.
- Refine the app icon to a warmer palette for better taskbar contrast.
- Upgrade desktop runtime and security dependencies, including Tauri, updater installation hardening, bundled SQLite, HTTP/WebSocket/gRPC, audio/clipboard runtimes, and libopus 1.6.1 for recording.

### Fixed

- Release macOS CoreAudio streams cleanly after recording stops so the microphone is not held open.
- Restore the 18pt macOS menu bar tray icon size.

## [0.22.1] - 2026-12-10

### Fixed

- Stabilize the HUD recording halo and bottom acoustic horizon across noisy environments, hardware noise-gated microphones (such as Intel SST on Windows), close-talk microphones, and RDP audio: use smoothed percentile noise-floor tracking with wider upper SNR headroom, fade smoothly through the release envelope on digitally gated pauses instead of snapping dark, and keep live level response with dynamic `prefers-reduced-motion` updates.
- Refresh the Windows Shell icon cache after NSIS installation or in-place upgrade so Desktop, Start Menu, and Taskbar shortcuts immediately display the updated VoiceX icon.
- Make output mute shutdown tests deterministic and remove flaky host-dependent test cases from CI.

## [0.22.0] - 2026-12-10

### Added

- Add `cohere-transcribe-2.0` and `cohere-transcribe-2.0-nano` presets for Cohere batch speech recognition.
- Unify LLM model discovery and selection across providers, supporting refreshable model lists and custom model ID entry.

### Changed

- Redesign the dictation HUD with a unified luminous optical style: replace recording bars and the waiting spinner with a hollow soft halo responding to microphone input, transition to a centered bottom acoustic horizon while streaming text, switch to an ice-blue dual-arc halo while waiting for recognition, and replace the dictation translate chip with a champagne-gold optical light.
- Modernize the VoiceX app icon across macOS, Windows, and the sidebar, unify tray glyphs, and adapt Windows tray icon contrast to light and dark taskbars.
- Refresh bilingual README screenshots and documentation for the unified luminous HUD, updated icons, General settings, LLM settings, and Overview insights.

### Fixed

- Clear silent microphone input reliably, capture short speech bursts in the recording level meter, and fade the HUD out cleanly upon completion.

## [0.21.0] - 2026-12-09

### Added

- Add cross-platform offline speech recognition via `Local ASR (transcribe.cpp)` for Windows (CPU) and Apple Silicon macOS (Metal), bundled with `transcribe.cpp` v0.6.0 and Silero VAD speech detection. Downloads Qwen3-ASR 0.6B GGUF models (`Q4_K_M` and `Q8_0`) on demand from HF Mirror or Hugging Face with SHA-256 verification, prewarms during recording with 60-second idle auto-unload, chunks long speech audio, cleans up sessions on exit or restart, and bundles the required Windows Visual C++ runtime libraries.
- Add Doubao Seed-TTS 3.0 as the default Volcengine read-aloud model, with optional speaking-style instructions and separate saved voices per model.
- Show an opening-silence hint in the recording overlay if no microphone sound is detected during the first five seconds.
- Show both the original ASR result and the original final result in the History Re-transcribe dialog when they differ, and indicate when LLM correction made no changes.

### Changed

- Unify recording overlay level bars driven directly from microphone levels, and preview batch ASR output while LLM correction is running.
- Update the README ASR engine overview and add a built-in ASR model presets table.
- Reduce Rust build cache growth and add targeted cleanup via `pnpm clean:rust`.

### Fixed

- Match macOS hotkeys using their event modifiers.
- Check the macOS Fn key state before injecting text.

## [0.20.2] - 2026-12-07

### Added

- Add Baidu Qianfan and Tencent Cloud realtime speech recognition. Baidu requires access to Qianfan realtime ASR. Tencent supports Hunyuan ASR, Chinese-English Model 2.0, and dictionary hints.
- Offer Gemini 4 Live as an experimental recognition model. Transcripts usually arrive after recording stops.
- Add a General settings page with system permission status and a launch-at-login switch for macOS 13 and later and Windows. VoiceX starts in the background when launched at login.

### Fixed

- Handle Gemini Live final transcript timeouts, keep the recording in History, and avoid reconnecting a session after recording has stopped.
- Preserve paired punctuation from the source text in read-aloud captions.

### Changed

- Default new Qwen realtime configurations to Qwen Audio 3.1 Message.
- Reduce recording overlay work by removing unused spectrum processing and duplicate transcript events.
- Add macOS diagnostics for right Shift handling and keyboard event tap recovery.

## [0.20.1] - 2026-11-29

### Added

- Select Qwen Audio 3.1 Message alongside Streaming in Qwen realtime ASR. Message is designed for short dictation and offers optional built-in cleanup for filler words and repetitions.
- Remove another paired device from Sync settings. This revokes its sync access and preserves shared history. Self-hosted accounts need an updated v2 relay to use device removal.

### Fixed

- Resume synchronization from the last saved position after a rate limit instead of restarting the sync.

### Changed

- Separate Rust test compilation from offline test execution in CI. Reuse build caches, run the unit suites that contain tests, and make the macOS system speech smoke test opt-in.
- Log modifier-key state when macOS paste times out waiting for keys to be released.

## [0.20.0] - 2026-11-25

### Added

- End-to-end encrypted device sync for usage statistics, dictation history and edits. Pair additional devices with a single-use invitation and recover concurrent edits in History.
- Separate per-device switches for dictionary words, replacement rules and custom prompts. On first enable, merge existing content. Conflicting rules pause until resolved, and alternate prompt versions remain available in Sync settings.
- View usage across all devices or only this computer, including breakdowns by ASR and LLM model.
- Self-hosted v2 HTTP/SSE relay, account and device administration, and offline v1 migration and repair commands. Upgrade the relay before enabling the new categories.

## [0.19.4] - 2026-11-22

### Added

- **LLM model pickers, caching, and OpenAI service tier** — load OpenAI, Gemini, and custom-endpoint model lists with a 24-hour local cache and 1-hour failure cooldown (with manual refresh); choose Standard or Fast service tier for OpenAI; choose per-model reasoning effort for Gemini and inspect sent reasoning parameters plus token and throughput metrics in the connection test; add Gemini native API mode for custom endpoints.
- **Recording ready cue** — show the HUD immediately on hotkey press while opening the microphone asynchronously, and play a soft cue when the microphone is ready (enabled by default; mutes output after the cue when **Mute while recording** is on).
- **Remove extra blank lines** — add an option in **Text rules** to remove blank lines from dictation output while keeping regular paragraph and list line breaks.

### Changed

- **ElevenLabs ASR defaults** — default new and empty configurations to `scribe_v3_live` (realtime) and `scribe_v3` (batch), while keeping `scribe_v2_realtime` and `scribe_v2` selectable.
- **Audio, storage, and paste latency** — offload audio capture processing off the real-time audio callback thread, cache settings and precompiled replacement rules in storage, move recent-app writes off the hotkey path, and shorten the clipboard pre-paste delay for local apps.

### Fixed

- **Session isolation & HUD** — isolate asynchronous microphone startup and readiness state per recording session; restore the LLM-correcting shimmer and smooth sweep cadence in the HUD.
- **Input settings** — hide offline audio devices from the mute-restore warning.

## [0.19.3] - 2026-11-18

### Fixed

- **Windows Remote Desktop dictation** — use a larger microphone buffer in RDP sessions to prevent dropped audio.
- **Recording playback** — save recordings correctly from microphones using 44.1 kHz and other sample rates that require conversion before Opus encoding.
- **History** — keep the recording when realtime recognition returns no text, so it can be played back or transcribed again.

## [0.19.2] - 2026-11-18

### Added

- **Target app icons** — show the app's system icon in Overview, per-app input settings, and History where it can be retrieved. Windows uses executable icons for desktop apps and the registered application ID for MSIX and UWP apps. Packaged apps that share a host can have separate statistics and input rules.

### Fixed

- **Icon lookup and caching** — app lists share cache keys, and saved input rules no longer overwrite newer observed install paths. The local icon cache automatically prunes to 10 MiB. A cache failure leaves recording and hotkeys available, and a file that cannot be removed no longer stops the rest of the cleanup.

## [0.19.1] - 2026-11-16

### Added

- **Activity & app usage overview** — Overview adds an **Activity & Apps** tab with a 52-week dictation activity grid (daily, weekly, or cumulative, by characters or count) and target-app usage breakdown (today, this week, this month, or all time; sorted by count, characters, or duration), plus top apps this week on the Core tab. Dictations record their foreground target app, and History can filter by target app.
- **DeepSeek ASR and TTS** — batch speech recognition (automatic language detection, up to 120 seconds and 8 MiB, no hotwords) and streaming speech synthesis with preset voices, sharing the DeepSeek LLM API key. Speech rate is not adjustable, and `voicex-tts` MP3 export is not yet supported. API calls have been tested; in-app validation remains pending.
- **Custom SenseVoice models for Coli** — specify an absolute SenseVoice model directory or ONNX file path (with its matching `tokens.txt`) in Coli ASR settings for realtime, batch, and SenseVoice post-recording refinement (`coli` 0.0.20 or later).
- **ElevenLabs Scribe v3 model options** — select `scribe_v3_live` or `scribe_v3` in ElevenLabs ASR settings; `scribe_v2_realtime` and `scribe_v2` remain the defaults while in-app validation of v3 is pending.

### Changed

- **Tray menu and Windows tray** — reading items use parallel labels (**Read Aloud** / **Read Translation**), give way to a single **Stop Reading** item while reading is active, and include keyboard shortcuts (Command keys on macOS, access keys on Windows). Double-clicking the tray icon on Windows opens the main window.
- **History row interaction** — click a history row (or press Enter when focused) to open its details, while ignoring clicks on row controls, during inline editing, or after selecting text.

### Fixed

- **Usage and activity accounting** — persist local history, device totals, and daily app usage in a single transaction; scope backfills and device-stats seeding to local history; keep undated legacy usage out of dated cumulative activity and display the excluded amount; ignore stale app-statistics responses and align weekly share denominators and month labels.
- **Post-edit observation** — end observation when a chat composer resets in verified Chromium editors on macOS (including Slate zero-width caret anchors) and supported Windows controls, while keeping the wholesale-rewrite guard where resets cannot be distinguished from hints; continue observing across transient `NoValue` reads during editor re-renders; improve final-edit capture stability and control coverage across Chromium, CEF, QtWebEngine, and NW.js apps.
- **In-app updates** — refresh stale update offers before downloading when a newer release is available, install already-verified cached packages offline, avoid re-checking on every visit to About, and clean up leftover Windows updater folders in `%TEMP%` on later launches.

## [0.19.0] - 2026-11-09

### Added

- **Managed local recognition** — Apple Silicon Mac builds bundle the Qwen3-ASR engine, so no separate CLI installation is needed. Download the 0.6B or 1.7B model from ModelScope or Hugging Face in ASR settings, pause and resume across app restarts, or switch sources while paused. Completed files are verified with SHA-256. Settings show model, cache and partial-download storage, with actions to download again, clear partial files, or delete a model and its cache.

### Changed

- Local models use VoiceX's managed app data directory; previously configured external model directories are not imported automatically. Engine updates ship with the app; managed models remain across app updates. Windows and Intel Macs do not offer local Qwen recognition.
- History search cancels superseded requests and runs independently of ordinary history access, keeping the window responsive while searching large histories.

### Fixed

- Switching or stopping history playback cancels pending audio loads, preventing an older recording from starting later.
- Sending dictated text in chat apps no longer lets a sudden replacement by input hints overwrite the captured edit. Earlier confirmed edits are retained when the replacement is ambiguous.
- Stopping hands-free dictation or double-tapping for translation no longer restarts the HUD entrance animation.
- Update installation checks again after downloading and proceeds only when dictation, reading and history work have finished. A busy refusal keeps the verified package for another attempt; repeated checks keep it only while the signed package is unchanged. Settings and cancellation remain effective if installation fails.
- Local model status and download progress avoid repeated storage scans; unavailable model storage does not prevent unrelated cloud recognition from starting.

## [0.18.5] - 2026-11-08

### Added

- **History search** — search all history on this device, including the original recognition, the text before your edits and the edited text. Space-separated keywords must all match; English ignores case. Filter by dictation, translated dictation, translate-and-read or failed recognition. Matches are highlighted, long records open at the matching sentence, and the search box shows how many records match. ⌘F / Ctrl+F focuses the search and Esc clears it.
- **Copy Last Dictation** — a tray menu item that copies your most recent dictation, for when it did not arrive in the target app.
- **Open logs folder** — About → Diagnostics opens the folder with `voicex.log` for bug reports.
- Release notes in About are shown as formatted text.

### Changed

- History shows play/stop in each row's toolbar, and switching pages no longer flashes a blank frame.
- Dictation opens the connection to the LLM while you speak, shortening the wait after you release the key on slower networks.
- Smaller app and update downloads.
- History stays responsive with long histories: lists load from an index and no longer block the window.

### Fixed

- Unexpected internal errors are now written to the diagnostic log, and history keeps saving after one.
- The reading-hotkey conflict warning no longer repeats at startup and when recording a hotkey.
- History recordings play even when the app falls back to its secondary IPC channel.

## [0.18.4] - 2026-11-08

### Changed

- **Default hotkey on macOS** — new installs use Right Command, which every Mac keyboard has; existing settings are kept. Windows keeps its chord.
- **In-app updates** — download from a mirror first and fall back to GitHub, so updates no longer stall where GitHub is slow. Packages are still verified with the built-in signing key.

### Fixed

- **No microphone** — when no input device is present, the HUD shows a clear error instead of disappearing, and the Input page warns until a microphone is connected.

## [0.18.3] - 2026-11-08

### Changed

- **Edge reading voices** — find voices more easily by language in reading settings.

### Fixed

- **Windows hotkeys** — prevent Alt/Win shortcuts from freezing the keyboard hook, and recover modifier state after missed key releases.

## [0.18.2] - 2026-11-08

### Added

- **In-app updates** — VoiceX checks for a new release shortly after launch and then once a day, and offers it in About and the tray menu. Updates install only when you choose, never during a recording or while reading aloud, and are verified against VoiceX's signing key before they replace the app. Automatic checks can be turned off in About. This version must be installed manually; later versions can be installed from within the app.

### Changed

- Windows releases ship the `.exe` installer only. If you installed the `.msi`, uninstall it and install the `.exe` to receive updates.

### Fixed

- A text field left with only a line break after sending (as some chat apps do) is treated as cleared, not as an edit of the dictated text.

## [0.18.1] - 2026-11-07

### Added

- **Permission setup** — Overview guides users through missing microphone and system permissions; macOS includes a helper for granting Accessibility and Input Monitoring.
- **ASR dictionary controls** — enable or disable the user dictionary separately for supported providers.
- **Reading length limits** — configure separate limits for reading and translate-and-read. Plain reading defaults to unlimited; translate-and-read defaults to 16K characters.

### Changed

- Redesigned the dictation HUD as a dark capsule and refreshed the bilingual README and screenshots.
- Edit records show changes inline, with a stacked comparison for longer edits.

### Fixed

- Preserve the source language in default reading cleanup prompts.
- Improved confirmed text display for live dictation, including Doubao and OpenAI; keep the HUD steady while text is being entered.

## [0.18.0] - 2026-11-06

### Added

- **Local edit records** — optionally observe changes to dictated text in supported applications and review the original output alongside the last captured stable edit in History → Edits. Tracking is off by default; edits stay on this device and follow the dictation's retention policy.
- **Edit history entries** — edit the final text directly from either history view, copy the edited result, or restore the original output. Manual edits take precedence over later observations; deleting an edit restores the original output.
- **Appearance controls** — choose light, dark, or system appearance from the sidebar.

### Changed

- Reworked settings into compact rows with inline help, grouped sidebar navigation, and connection-test status beside the test action. Refreshed Overview, bilingual labels, README content, and screenshots.
- Both history views load more entries on scroll. Changed dictations carry an edited badge and retain the previous output in Details.
- Recent-history context now prefers each entry's edited text when available. The LLM option still uses the last five inputs, with no additional model call or automatic learning.

### Fixed

- Preserve stable observed edits through transient input, field clearing, and later unconfirmed changes; reject stale observations and protect manual edits and deleted records.
- Improved bounded native reads, text-range tracking, long-dictation windows, and supported macOS AppKit, WebKit, and Electron controls, with IME composition safeguards.
- Keep open history details up to date after edits, preserve the loaded history depth during refresh, and process update notifications received while loading.
- Show copy success and copy/delete failures in ordinary dictation history.

Automatic observation covers only supported controls within a short observation window; history can always be edited manually. This release stores final edits for review and reuse. Automatic vocabulary learning, correction rules, and writing-style learning remain future work. Windows observation and real IME interaction have not completed hardware acceptance testing.

## [0.17.5] - 2026-11-04

### Added

- **Translate history to English** — translate the final text of an existing history entry, compare source and translation, copy the result, cancel or retry. The translation does not create a new history entry.

### Changed

- **Gemini ASR** — realtime and batch are now modes of one provider. Realtime defaults to `gemini-3.5-transcribe-live`; `gemini-3.8-live` is also available and may return text after recording and incur audio output charges. Optional post-recording batch refinement is off by default. Existing Gemini Live provider settings migrate to realtime mode; the retired `gemini-3.1-flash-live-preview` selection migrates to `gemini-3.8-live`.
- **Soniox** — new configurations default to `stt-rt-v6`; existing model selections are preserved, with v5 and v4 still available.
- **OpenAI ASR and LLM** — added `gpt-live-transcribe`, mode-aware model selection, optional post-recording batch refinement with a separate model, and optional account model listing for LLM settings; manual model entry remains available.

### Fixed

- Corrected OpenAI batch language and keyword parameters and minimum reasoning settings for GPT-6 Astra and GPT-6.1 Sol.
- Improved Gemini Live session completion and transcription handling after recording ends.

## [0.17.4] - 2026-10-24

### Added

- **Command-line MP3 export** — `voicex-tts` converts text and Markdown files to MP3 with the desktop app's TTS and LLM settings. Supports speech cleanup, translation, voice and speed overrides, and saving the prepared text. Output is replaced only after synthesis finishes successfully.

### Changed

- **Subtitle-style reading captions** — larger text in a transparent window that stays fixed between sentences, with placement based on each screen's work area above the Dock or taskbar. Windows captions allow clicks through to the application underneath. Sentence-ending punctuation is simplified for display without changing the text sent to speech synthesis.

### Fixed

- **Text injection** — improved macOS Unicode typing, clipboard format preservation and cancellation during queued input. Dictation follows the application focused when injection starts, including when switching applications during recognition; per-app overrides follow that destination. Restored clipboard bridge paste behavior for remote-desktop clients.
- **Microsoft Edge reading** — updated synthesis and voice discovery to the service's v2 authentication and consumer speech endpoint.
- **Translation setup errors** — validate the selected reading LLM before reading the selection; configuration errors keep the caption layout and allow another attempt after setup.
- **Windows terminal selection** — skip the Ctrl + C compatibility path in recognized terminal controls so reading does not interrupt the running command.
- **Synced recording counts** — count recordings independently of the usage-event cursor, repair counts from existing history, and avoid counting replayed sync events twice.
- **Windows right Win key** — recognize the right Windows key and preserve existing saved hotkey bindings.
- **Soniox endpoint delay** — reject invalid endpoint-delay settings before connecting, with a visible configuration error.
- **Long-document MP3 preprocessing** — keep the 5000-character LLM split and retry only the failed piece for transient errors, with bounded delays and cancellation.

### Developer tooling

- LLM benchmarks default to quick comparisons, maintain rolling standings and can import saved quick results without new model calls. The previous evaluation pipeline remains available with `--full`.

Windows native selection, right-Win bindings and caption click-through still need verification on a real machine.

## [0.17.3] - 2026-10-19

### Added

- **Anthropic and DeepSeek LLM providers** — configure either directly in LLM settings; Anthropic uses its native Messages API.
- **StepAudio 3 ASR** — select `stepaudio-3-asr-max` for batch recognition, with incremental text returned after recording stops.

### Fixed

- **ASR failures are visible and recoverable** — configuration and provider errors appear in the HUD; startup failures stop recording, and failed audio remains in history for retry. Empty results show a clear message, while diagnostic logs retain the original error. Short recordings are no longer discarded by a duration threshold.
- **Microsoft Edge reading** — updated the synthesis and voice-list endpoints to restore online reading after the previous endpoint began rejecting requests.
- Qwen ASR settings now follow the selected model's supported options; Soniox realtime authentication and Gemini reasoning parameters are corrected.
- Updated provider defaults and retired ASR presets. Known compatible legacy defaults migrate precisely; unsupported saved models show an explanation, and custom endpoints and model choices are preserved.

### Developer tooling

- LLM benchmarks add parallel execution, native Anthropic support, whole-text evaluation, versioned scoring and a local feedback page.

## [0.17.2] - 2026-10-05

### Added

- **Tray reading controls** — start Read Selection or Translate and Read from the tray menu, and stop an active read there. Windows tray reading still needs testing on a real machine.
- Page rendering errors now show an error message and a retry button, while other pages remain accessible.

### Fixed

- **Blank LLM settings after adding a custom endpoint** — upgrading restores the page and preserves existing configuration; no database editing or reset is needed.
- Short-sentence punctuation cleanup now excludes trailing punctuation from the character count. Exact replacement rules also match text that ends in punctuation.
- LLM prompt hints now display the literal `{DICTIONARY}` and `{INPUT_HISTORY}` placeholders correctly.

### Developer tooling

- Production translation checks run before every build and reject invalid message syntax.

## [0.17.1] - 2026-10-02

### Added

- **Mute while recording** — an optional switch under Input → Microphone mutes the default output during dictation and restores it afterwards, without changing volume. Devices awaiting restoration are retried after reconnecting or restarting VoiceX. Unsupported devices and restore failures appear in settings; Windows device behavior still needs testing on a real machine.

### Developer tooling

- `tools/llm-bench` scoring v6 adds balanced quality and speed scores, severe-hallucination checks, and a short assessment per model. Saved runs can be replayed or rescored. See [the benchmark guide](tools/llm-bench/README.md).

## [0.17.0] - 2026-10-01

### Added

- **Reading on Windows** — Read Selection, Translate and Read, captions, and clipboard reading now work on Windows. Compatibility across applications still needs broader testing.
- **Microsoft Edge online speech** — use searchable online voices without an account, API key, or Edge installation. Supports streaming playback, timed captions, and per-engine voice settings; text is sent to Microsoft's service.

### Changed

- Windows defaults to Edge online speech; macOS keeps the system voice. Existing Windows settings using the unavailable system voice migrate to Edge.
- Default Windows reading keys are **Ctrl + Alt + Win + R / T** to avoid common shortcut conflicts. Custom bindings are preserved.

### Fixed

- Windows reading shortcuts no longer leave a bare Alt or Win tap that opens a menu.
- Reading with an unsupported engine now reports an error on the HUD.

### Developer tooling

- `tools/llm-bench` improves word-order scoring and adds Abaqus and Midas dictionary terms.
- Windows selection rules can be tested on macOS and Linux.

## [0.16.0] - 2026-09-25

### Added
- **Translate and read** *(macOS)* — select text, press **⌥⌘T** (configurable), and VoiceX has the LLM translate it into the target language (English by default) and reads the translation aloud. It has its own hotkey, its own LLM picker (follow the LLM page, a provider, or a custom endpoint) and optional per-language voice overrides. The HUD shows a wand while the model works; the key or **Escape** cancels, and any reading key stops a read in progress. Selections up to 5000 characters are sent. A failed, timed-out or unconfigured LLM is reported on the HUD and never falls back to reading the untranslated text. The source and translation can be kept on the History page (on by default) and optionally copied to the clipboard.
- **Captions on the HUD** *(macOS)* — with captions on (the default), the HUD switches to a text-only layout and shows the sentence being spoken, for plain and translated reads alike. Text is synthesized sentence by sentence, one cloud request per ~120-character piece; `qwen-audio-3.1-tts-flash` is the exception and keeps a read in as few requests as the service takes, placing captions from the service's own per-character timing. The default system voice (`say`) reports no progress, so it keeps the compact HUD.
- **Read the clipboard when nothing is selected** *(macOS)* — both reading keys fall back to the clipboard's plain text when the selection is empty or cannot be read. The HUD labels such a read "Clipboard". Secure input, missing permissions and a changed foreground app still report their own errors, and content a password manager marks as concealed is never read. On by default; the selection's Copy fallback is now called the compatibility mode to keep the two apart.
- **Tidy before reading** *(macOS, opt-in)* — a plain read can go through the LLM first to strip Markdown, HTML markup and link URLs. If tidying fails, the original text is read.
- **Qwen-Audio 3.1** — `qwen-audio-3.1-tts-flash` is now the default Alibaba Cloud reading model: the same endpoint as 3.0 but billed by audio token, about a sixth of the price for the same text, with its own 41-voice table (3.1 rejects every 3.0 voice id). `qwen-audio-3.1-asr-flash-streaming` and `qwen-audio-3.1-asr-flash` join the Qwen ASR model list with 3.0's hotword, context and VAD options. See `docs/qwen-audio-3.1-research-2026-09-23.md`, including where 3.1 streaming ASR costs more than 3.0 (short utterances sent with a dictionary).
- **Reading style instruction for Alibaba Cloud** *(macOS)* — Qwen-Audio 3.x and CosyVoice v3.5 accept a natural-language delivery instruction. The default asks for a calm, even delivery suited to technical text, which measurably softens the timbre jump where the service starts a new chunk. Models that do not take one (CosyVoice v3 system voices, Qwen3-TTS) hide the field and send nothing.
- **Reading statistics on the Overview** — a second section counts plain reads, translated reads, characters read, reading time and the LLM calls reads triggered, per device and account-wide. A read counts once the engine has accepted it. With sync on, per-device totals travel on a new sync-server endpoint (`PUT /v1/usage/tts`); an older server answers 404 and history sync is unaffected, so the two can be upgraded in either order.

### Changed
- **Every LLM is asked for its lowest reasoning by default** — correction and translation of short text gain nothing from thinking and lose seconds to it. The LLM page defaults every provider to "Auto lowest", resolved per provider, host and model (`thinking: disabled` on Volcengine Ark, `reasoning_effort` where the vendor honours it, nothing for an unknown custom host), and shows the exact fields that will be sent. A stored Volcengine `minimal` migrates to the new default. OpenAI and custom endpoints can also name a level or send none, and custom endpoints take an **extra request fields** JSON object merged over the request body. The measurements behind each rule are in `docs/llm-reasoning-knobs-2026-09-20.md`.
- **No fixed output cap on LLM requests** — the 4096-token cap on OpenAI, Qwen, Gemini and custom providers let reasoning models spend the whole budget thinking, so long translations came back cut. The cap is gone, and a reply that stopped at the output limit is now an error on every API shape instead of being used as-is.
- **Tables are read as sentences** — the reading and translation prompts now recognise a table copied from a web page (tab-separated rows), open with what the table is about and read each row as one sentence, instead of reading cell by cell. Code blocks get a one-line summary.
- **The Reading settings page is regrouped** by hotkey and engine: plain reading and translate-and-read are two hotkey rows with their own switches, and voice, rate, pitch and volume sit under the engine that owns them, showing only the sliders that engine honours.
- Translate-and-read history rows stay on this device: they are not uploaded by sync and do not count toward dictation usage.

### Fixed
- **Digit keys in hotkeys were recorded as other keys** — digits were numbered by ASCII while special keys used macOS keycodes, so seven digits collided: `Ctrl+Opt+Cmd+1` was shown and stored as `… + Space`, and a bare `7` counted as a modifier-only binding. Digits now have their own codes. Stored bindings on `2`, `4` and `9` are migrated automatically; **a hotkey recorded on `0`, `1`, `3`, `5`, `6`, `7` or `8` has to be recorded again**, because the stored value cannot say which key was pressed.
- **Alibaba Cloud read numbers with pauses** — text with a space on each side of a number (which the LLM stages produce routinely) was spoken by Qwen-Audio 3.x as 「有、八、个」. The space between Chinese text and a token containing a digit is now closed before synthesis; captions still show the text as written.
- **A caption piece could be cut inside a number or a file name** (`10.05`, `1.13%`, `window.rs`), so each half was normalised on its own. ASCII punctuation is a sentence boundary only when no letter or digit follows it.
- Stopping a read before its first audio byte is a clean stop rather than a decode error in the log.

### Developer tooling
- `tools/llm-bench` scores correction by diffing each case's input against its expected text (dictionary, semantic and filler-cleanup sites, settled by code where possible and by the TypeSafe judge otherwise), times latency on a log scale against the app's own correction timeout, keeps every run's report and results on disk, and separates standings by scoring version.
- `docs/tts-regression-testing.md` and `scripts/tts/` describe and drive the reading regression runs, including HUD lifecycle probes, with hotkeys read from the app's settings.

## [0.15.0] - 2026-09-14

### Added
- **Streaming ASR now honours the system proxy** — Qwen, Fun-ASR, OpenAI Realtime, Gemini Live, Soniox and ElevenLabs opened a raw TCP socket and ignored HTTP(S)/SOCKS settings, so a Windows machine (or a Mac) behind a corporate proxy could not reach DashScope at all. Connections now follow environment variables and the OS proxy: WinHTTP on Windows, including PAC/WPAD; System Configuration plus PAC on macOS. A failed proxy is an error, not a silent fallback onto a direct route.
- **Shared ASR model catalogue** — Settings → ASR lists models from one table, with legacy / preview / unavailable tags and a typed custom id. Newly surfaced options include Soniox `stt-rt-v5` (now the default; `stt-rt-v4` stays as legacy), Gemini `gemini-3.5-flash-lite` / `gemini-3.5-transcribe` / `gemini-3.5-transcribe-live`, Cohere `cohere-transcribe-arabic-07-2026`, and the Qwen batch snapshot `qwen3-asr-flash-2026-02-10`. Qwen-Audio 3.0 (`qwen-audio-3.0-asr-flash-streaming` / `qwen-audio-3.0-asr-flash`) was already selectable in v0.13.0; this release is what was missing from the v0.14.0 Windows build after that — the proxy path and the updated catalogue, not the model family itself.
- **Microsoft Azure Speech as a reading engine** *(macOS)* — Settings → Reading can now use an Azure Speech resource (region + key). The free tier is 500K characters a month and refuses rather than billing past that. Voice, rate and volume are stored on this engine alone.
- **Xiaomi MiMo TTS** *(macOS)* — the same MiMo open-platform key as MiMo ASR. Streaming is raw PCM at 24 kHz (MP3 chunks stuttered), resampled to the device rate; there is no speed parameter, so the rate slider is hidden and a style-instruction field is offered instead.
- **CosyVoice-v3-flash and CosyVoice v3.5 Flash on Alibaba Cloud TTS** *(macOS)* — v3 ships system preset voices; v3.5 has none, so the picker becomes a `voice_id` field for Model Studio Voice Design or Voice Cloning. v3.5 shares v3's 120-character piece size.
- **Optional translucent HUD** — Input Settings can fade the overlay (window alpha on macOS, WebView2 CSS alpha on Windows). Off by default.

### Changed
- **Alibaba Cloud TTS defaults to Qwen-Audio 3.0** *(macOS)* — new installs use `qwen-audio-3.0-tts-flash` (larger roster, 9000-character pieces). `qwen3-tts-flash` stays in the picker for its dialect voices. Four missing flash voices (龙泡泡, 龙火火, 龙川叔, loongeva) and seven verified basic voices were added; a typed id still reaches the rest of the catalogue.
- **Long reads are split, not truncated** *(macOS)* — cloud engines cut at sentence boundaries and stream piece after piece into the same decode pipeline, so a long selection is read in full. Cancellation still stops immediately. The HUD "trimmed" chip is gone because nothing is trimmed any more.
- Gemini batch now defaults to `gemini-3.5-flash-lite`. Soniox defaults to `stt-rt-v5`.

### Fixed
- **Safari selections came back empty** *(macOS)* — WebKit web areas answer `AXSelectedText` with `kAXErrorNoValue` whether or not anything is selected, so every Safari read fell through to a synthetic Command + C and failed if the page was slow. When the focused element advertises `AXSelectedTextMarkerRange`, the text is now read through `AXStringForTextMarkerRange`: no key synthesis, no clipboard, not blocked by secure input.
- **A late Command + C could overwrite the clipboard** *(macOS)* — the 300 ms copy budget does not cancel the key that was posted, so a busy application that missed it still wrote the selection later, with nobody left to put the snapshot back. The change count is watched for another two seconds and restored under the same rule.
- **Pasteboard injection left recognised text on the clipboard, and RDP pasted stale content** — clipboard backup → paste → restore now applies to every target again (restore runs on a detached thread so the HUD does not linger for the restore delay). Per-app overrides can opt out with `skipClipboardRestore`; those targets bounce activation through VoiceX first, which is what makes a remote-desktop client re-announce the Mac clipboard.
- The HUD now opens on the screen under the cursor rather than a stale display.
- A refused cloud-TTS start (missing key or voice id) now reaches the HUD instead of vanishing from "preparing" in silence.
- Transient cloud-TTS failures are retried; CosyVoice's silent-output budget no longer drops fast speech; a held hotkey chord is tolerated before the copy fallback; the system `SpeechSynthesizer` text limit is measured rather than guessed.
- Hotkey modifier matching is seeded from the session's authoritative flags. `FlagsChanged` is classified without leftover state, and a disabled event tap is revived *(macOS)*.
- Gemini thinking is constrained to the lowest supported level, so correction no longer spends the thinking budget on a short rewrite.
- The sync server reaps peers that vanish without a FIN (TCP keepalive + HTTP/1.1 idle timeout) and skips `device.updated` events when name, platform and app version did not change.

## [0.14.0] - 2026-08-13

### Changed
- **The local reading voice is now the Spoken Content voice, which on current macOS is usually a Siri one** *(macOS)* — `AVSpeechSynthesizer`'s catalogue is compact-only: Siri Neural voices are missing from `speechVoices()` and refused by `voiceWithIdentifier`, so the built-in engine could never reach the voice the system itself reads with. Leaving the voice unset now speaks through `/usr/bin/say` with no `-v`, which uses whatever System Settings → Accessibility → Spoken Content is set to — the same voice you get from the terminal. Picking a listed voice still goes through `AVSpeechSynthesizer` as before. **This changes what you hear if you were on the default voice.** `say` has no volume or pitch flag, so those two rows are hidden while the default is selected and the system's own settings apply; rate still works.

### Fixed
- **Starting dictation while VoiceX was reading cost you the recording HUD** — the reading overlay's linger-hide was scheduled after dictation had already claimed the window and cancelled the pending hide, so the recording HUD disappeared a few hundred milliseconds after it appeared (2.6 s on a failed read), and the next dictation tap stopped a session the user thought had never started. The reading driver now learns that dictation took the window and skips the hide. The same press was also delayed by up to two seconds: the system voice's stop waited on the main thread, and dictation's key event sits behind that stop on the same worker — it no longer waits.

## [0.13.0] - 2026-08-13

### Added
- **Read selection — VoiceX now also speaks** *(macOS)* — select text in any application, press **⌥⌘R** (configurable), and VoiceX reads it aloud; press it again or **Escape** to stop. Selection is read straight off the Accessibility API in 8–15 ms where the application exposes it, and falls back to a synthesized Command + C with clipboard snapshot and restore where it does not; the fallback can be switched off in Settings → Reading, at the cost of Safari and VS Code support. If the clipboard cannot be snapshotted the read is refused rather than risking the user's clipboard. Reading and dictation are mutually exclusive — starting dictation stops speech, so the microphone cannot record it back. Nothing about a read is persisted: no history, no synthesized audio, and ordinary logs carry lengths, sources and error codes rather than the text.
- **Three reading engines, each with its own voice settings** — the macOS system voice (offline, no configuration), **Volcengine Doubao Seed-TTS 2.0**, and **Alibaba Cloud Model Studio 百炼** with a model picker for `qwen3-tts-flash` (48 voices including Beijing, Shanghai, Sichuan and Cantonese) and `qwen-audio-3.0-tts-flash` (longer text per read). Both cloud engines stream, so speech starts in roughly 430–620 ms instead of after the whole selection is synthesized. Voice, rate and volume are stored per engine — the identifiers do not carry across providers — and pitch is offered only for the system voice, the one engine where it means anything. Cloud reads are truncated at the provider's text limit, preferring a sentence boundary. See `docs/tts_plan.md` for the design and `docs/aliyun-tts-provider-research-2026-08-13.md` for the Alibaba Cloud protocol survey and the probe script behind it.
- **Reading state in the HUD** — the overlay shows reading with its own icon and label, a waveform driven by the real output level for the cloud engines (the system voice never hands over audio, so no waveform is invented for it), and failures in words rather than only in the log.
- **Selection diagnostic** — with diagnostics enabled, Settings → Reading can perform one instrumented read after a five-second countdown and report which application had focus, what it advertised, which path was taken and how long it took. Meant to be pasted into a bug report, so it carries no selected text.
- **Qwen-Audio 3.0 ASR** — DashScope's new ASR family (`qwen-audio-3.0-asr-flash-streaming` for realtime, `qwen-audio-3.0-asr-flash` for batch) can now be selected under the Qwen provider, alongside the existing Qwen3-ASR models. Adds workspace-scoped endpoints, inline hotwords with a configurable weight, precompiled vocabulary IDs, recent-transcript context, semantic endpointing, VAD sentence silence and an optional silence heartbeat. The realtime path shares one DashScope `/inference` client with Fun-ASR.
- **Qwen3-ASR as a local offline provider** *(macOS / Linux)* — Alibaba's open-weight model (Apache-2.0) can now be selected in Settings → ASR, driven through the external `qwen-asr` CLI. Audio never leaves the machine. Language forcing defaults to Chinese and the user dictionary is passed as a biasing prompt, since both measurably improve accuracy. Recognition is whole-utterance (text appears on hotkey release); the CLI emits no incremental output. See the README for setup.
- **Latency tier for OpenAI Realtime** — `gpt-live-transcribe` sessions expose OpenAI's `delay` setting (`minimal` … `xhigh`) to trade first-token latency against accuracy.

### Changed
- **OpenAI ASR moved to `gpt-transcribe` / `gpt-live-transcribe`** — the default model is now `gpt-transcribe`. The user dictionary is sent through the native `keywords` parameter instead of being appended to the prompt, and the language hint accepts a comma-separated list (e.g. `zh, en`) forwarded as `languages`. In an A/B on the same audio, the four proper nouns that the old prompt-stuffing path got wrong were all transcribed correctly. Legacy models (`gpt-4o-transcribe`, `gpt-4o-mini-transcribe`, `whisper-1`) remain selectable and keep the prompt-stuffing behaviour, which the settings copy now states explicitly.
- Expanded VoiceX from thirteen to fourteen ASR backends.
- VS Code is asked to build its accessibility tree (`AXManualAccessibility`) before a read falls back to Copy. An allow-list, not a rule for Electron as a class — Chrome and Claude Desktop serve the selection untouched — and only after a read has actually come up empty, so a healthy application is never poked.

### Fixed
- **OpenAI Realtime transcription was broken** — the client still used the Realtime beta interface, which OpenAI removed on 2026-05-12; session creation returned HTTP 404, so realtime mode could not run at all. Migrated to the GA interface: `?intent=transcription` on the WebSocket URL, session configured via `session.update` with the nested `audio.input` shape, no `OpenAI-Beta` header, and no ephemeral-token round trip. `turn_detection` is now `null`, which `gpt-live-transcribe` requires and which matches VoiceX's push-to-talk model.
- **Windows was half-offered both new features.** Qwen3-ASR (local) appeared in the provider picker on every platform even though the `qwen-asr` CLI it drives builds against Accelerate/vDSP and is macOS / Linux only, so choosing it on Windows produced "`qwen-asr` was not found" at the first hotkey press. It is now disabled there with the reason on the option, and the client refuses it outright — settings sync can still carry the choice over from a Mac. The read hotkey was already skipped at startup off macOS, but the settings command could still bind it, which would have swallowed ⌥⌘R from the foreground application in exchange for an unsupported-platform error; it now follows the same rule, and Settings → Reading says the key is not registered rather than only that the platform is unsupported.

## [0.12.0] - 2026-07-28

### Added
- **Google Gemini as a built-in LLM provider** — Gemini (default `gemini-3.5-flash-lite`) can now be selected directly in Settings → LLM for ASR correction and translation, with its own API key, model, and base URL settings, plus history metadata and connectivity test support.
- **Context enhancement for Fun-ASR Realtime** — the user dictionary is now passed to Fun-ASR as recognition context, improving accuracy on domain terms and proper nouns. Only the models that support it (`fun-asr-realtime`, `fun-asr-realtime-2025-11-07`) use it; other models log an explicit warning instead of silently dropping the dictionary.

### Changed
- The Fun-ASR model dropdown now lists the missing snapshot models (including `fun-asr-flash-8k-2026-01-28`) and tags each option with its context / hotword capability. A warning is shown when a dictionary is configured but the selected model does not support context enhancement.
- ASR-recognized and injected-text previews are now logged unconditionally at info level to make field diagnosis easier.

### Fixed
- **Clipboard paste into macOS remote-desktop clients** — Cmd+V is now synthesized as a raw `HIDSystemState` CGEvent, which is the only event source Microsoft "Windows App" bridges the Mac clipboard for; previously the remote session pasted stale content. The timed clipboard restore is also skipped for per-app override targets, so a slow remote clipboard channel can no longer read back the pre-injection clipboard.

## [0.11.0] - 2026-07-07

### Added
- **Xiaomi MiMo ASR** — added MiMo (`mimo-v2.5-asr`) batch transcription via its OpenAI-compatible chat/completions endpoint, including API key/model/base-URL/language settings, provider selection, history metadata, and the provider probe. The recording is compressed to MP3 on macOS/Linux (or WAV on Windows) so it fits the service's 10 MB input limit.
- **Multiple named custom LLM endpoints** — the custom LLM provider can now store and switch between several named endpoints, and existing single-endpoint configs are migrated automatically at startup.

### Changed
- Expanded VoiceX from twelve to thirteen ASR backends.

### Fixed
- The LLM correction timeout now scales with input length, so longer transcripts are less likely to time out prematurely.

## [0.10.0] - 2026-04-26

### Added
- **StepAudio 2.5 ASR** — added StepFun batch transcription via HTTP + SSE, including API key/model settings, provider selection, history metadata, and re-transcription support.
- **Per-app text injection overrides** — Input Settings can now remember recent target apps and choose pasteboard or typing mode per application, so apps with special editor behavior can use their own injection strategy.
- **LLM connectivity test** — Settings → LLM can send a real correction probe with the active provider and model, then show status, response time, test input, and model output.
- **History replay injection test** — saved recordings can now be re-transcribed, post-processed, and injected into the current foreground app for end-to-end provider and injection checks.

### Changed
- Expanded VoiceX from eleven to twelve ASR backends.
- Re-transcription now returns the final post-processed text in addition to ASR and LLM intermediate results, and it respects the original history mode when choosing assistant vs. translation prompts.
- Clipboard injection and macOS paste shortcuts now use steadier timing to improve reliability in editors that process paste events slowly.
- The compact HUD now keeps the processing intent chip visible during batch and compact states.

### Fixed
- Prevented the HUD from stealing input focus and preserved the original foreground app context when recording starts.
- Hardened hotkey session races around rapid start/stop/cancel flows.
- Empty Qwen sessions that exit because of silence are now handled without leaving stale session state.

## [0.9.5] - 2026-04-09

### Changed
- Refined the Fun-ASR settings UI so placeholder text follows the active locale and failure states reuse shared theme tokens.
- Short accidental recordings under 800 ms are now discarded before transcription starts.

### Fixed
- On macOS, the HUD overlay now follows the currently active Space when recording is triggered from another desktop.
- Very quiet dictation is no longer prefiltered as "silent" before batch recognition, so low-volume recordings can still reach the ASR pipeline.

## [0.9.4] - 2026-04-08

### Added
- **Fun-ASR realtime provider** — added DashScope Fun-ASR as a dedicated low-latency realtime backend, including region-specific endpoints, model selection, and optional language hints.

### Changed
- Expanded VoiceX from ten to eleven ASR backends.
- Updated Qwen batch handling to prefer compressed recording files and to surface provider-imposed recording caps directly in Settings when users configure a longer duration.

### Fixed
- Failed batch transcriptions are now preserved in local history with their audio and error details intact, so users can retry re-transcription later instead of losing the recording immediately.
- Qwen batch and Qwen realtime-plus-batch-refine now stop at the provider's current five-minute hard limit instead of recording longer and failing only at upload time.
- Qwen batch size preflight now checks the real Base64 request payload size, reducing avoidable `input_audio.data` oversize failures.

## [0.9.3] - 2026-04-06

### Added
- **Configurable Soniox endpoint delay** — the Soniox settings page now exposes `max_endpoint_delay_ms`, and leaving it empty preserves the provider default instead of forcing a hardcoded delay.

### Changed
- Refined the built-in Assistant correction prompt so default cleanup handles self-corrections, light transcript cleanup, and spoken-number normalization more reliably without over-formatting casual input.
- Refined the built-in Translation prompt so default translation better strips filler speech, corrects obvious ASR errors conservatively, and preserves technical terms before translating.

## [0.9.2] - 2026-04-04

### Added
- **ElevenLabs Speech-to-Text** — new ASR provider with realtime streaming, batch transcription, and optional post-recording batch refine flow.
- **ElevenLabs re-transcription and provider probe support** — saved recordings and provider checks can now exercise the ElevenLabs pipeline directly.

### Changed
- Expanded VoiceX from nine to ten ASR backends.
- Updated the settings UI and provider documentation to reflect ElevenLabs mode selection, model selection, language hints, and keyterm support.

### Fixed
- Improved failure handling for ElevenLabs batch and refine flows so errors stay visible and do not silently collapse the recording lifecycle.
- Disabling diagnostics now clears Soniox debug overrides immediately, preventing stale fault injection or mock-server state from leaking into later sessions.

## [0.9.1] - 2026-03-31

### Added
- **Real RMS-driven batch HUD waveform** — batch recording HUD now reacts to live input level instead of using a fake placeholder animation.
- **Compact batch HUD presentation** — batch mode now uses a narrower waveform-focused layout instead of reusing the wide streaming text window.
- **macOS text injection notes** — documented the newline-related typing-mode limitations and the current fallback strategy.

### Changed
- HUD presentation is now explicitly separated between `stream` and `batch` modes so batch processing can stay in a compact status-only flow.
- macOS multiline typing injection now falls back to pasteboard mode to avoid newline-triggered IME and text ordering issues.

### Fixed
- Fixed intermittent HUD flicker where a larger frame could flash briefly during HUD reuse and batch stage transitions on high-DPI displays.
- Fixed batch HUD stage transitions so batch recognition/correction no longer bounce back through the streaming text presentation.
- Improved macOS typing-mode reliability for multiline text injection.

## [0.9.0] - 2026-03-29

### Added
- **Soniox real-time ASR** — cloud streaming provider via WebSocket (`stt-rt-v4` model) with hotword support and language hints.
- **OpenAI ASR** — dual-mode provider supporting both batch file upload (`gpt-4o-transcribe`) and WebSocket realtime streaming, with language detection and prompt-based hotword injection.
- **Redesigned Overview page** — new status bar and reorganized stat cards for clearer at-a-glance metrics.
- **Tag-based hotword editor** — chip UI replaces the plain textarea for managing the hotword list.

### Changed
- Expanded VoiceX from seven to nine ASR backends.
- Sidebar navigation reorganized with grouped sections; "Dictionary" renamed to "Hotwords" across the UI.
- HUD text truncation now uses pixel-based measurement instead of character count, improving display accuracy for CJK text.
- ASR settings refactored into per-provider components for cleaner configuration.

### Fixed
- Soniox: trailing non-final tokens are now preserved at session end; correct model name shown in history records.
- Statistics: robust backfill for `total_recording_count` across per-device and sync scenarios.
- Windows CI: fixed pnpm workspace declaration, cache handling, and release workflow.

## [0.8.0] - 2026-03-27

### Added
- **Gemini Audio Transcription** batch ASR provider for whole-file uploads after recording stops.
- **Gemini Live Realtime** ASR provider with live input-audio transcription and configurable language hints.
- **Cohere Audio Transcription** batch ASR provider with configurable model and language code.
- **Provider comparison via re-transcription** — saved recordings can now be re-run through Gemini, Gemini Live, and Cohere in addition to the existing providers.
- **Automated Windows release packaging** via GitHub Actions, so publishing a GitHub Release can attach Windows installers without a separate Windows development machine.

### Changed
- Expanded VoiceX from four to seven ASR backends, covering both realtime streaming and higher-quality batch transcription workflows.
- Refreshed the English and Chinese README files to document the new ASR options, bilingual interface coverage, re-transcription workflow, and release process.

### Fixed
- Gemini Live is now exposed correctly in the re-transcription dialog so it can be selected for history-based comparisons.

## [0.7.0] - 2026-03-27

### Added
- **Bilingual UI localization** with Chinese and English support across the main window, tray menu, and HUD, including a follow-system language option.
- **History re-transcription** for existing recordings.
- **Batch ASR mode for Coli** to improve local offline recognition workflows.

### Changed
- Google Speech-to-Text re-transcription now uses the synchronous Recognize API for recordings up to 60 seconds.
- Tuned Coli VAD defaults for more reliable local ASR behavior.
- Refined the main window chrome by removing the redundant brand header and reducing top spacing.

### Fixed
- Increased the overall re-transcription timeout to 300 seconds.
- Re-transcription details now show the original ASR and LLM model names more clearly.

## [0.6.1] - 2026-03-27

### Fixed
- Fixed Windows local `coli` ASR startup when Node.js receives a `\\?\` verbatim path from canonicalized command discovery.
- Fixed Windows local `coli` ASR sessions that could stay active after stdin closed, delaying finalization.
- Suppressed transient console windows when the packaged Windows app launches local `coli` CLI processes.

## [0.6.0] - 2026-03-26

### Added
- **Local offline ASR** via [Coli](https://www.npmjs.com/package/@marswave/coli) — supports SenseVoice and Whisper models for fully offline speech recognition.
- **Qwen Realtime ASR** (DashScope) — Alibaba Cloud streaming ASR provider with `qwen3-asr-flash-realtime` model.
- **Google Cloud Speech-to-Text V2** — gRPC-based streaming with Chirp 3, multi-language support, and phrase boost.
- **Translation mode** — double-tap gesture triggers English translation via LLM, configurable trigger window.
- Case-insensitive keyword substitution rules (exact and contains patterns).
- History records now persist ASR and LLM model names for traceability.
- Windows tray icon improvements.
- LLM benchmark tool with Gemini and OpenAI Responses API support.

### Changed
- Improved history detail dialog with refined metadata layout.
- Better Windows CLI discovery and ASR finalization stabilization.

## [0.5.0] - 2026-03-05

### Added
- **Qwen LLM provider** (Alibaba DashScope) — `qwen3.5-flash` as default model.
- **LLM benchmark tool** (`tools/llm-bench/`) for evaluating ASR correction quality across providers.

### Changed
- Updated default models for Volcengine and Qwen providers.
- Tuned bilingual ASR defaults.

## [0.4.0] - 2026-01-24

### Added
- **Cross-device history sync** — self-hosted sync server (`sync-server/`) with HMAC shared-secret authentication.
- Device usage statistics tracking and per-device aggregation.
- History record deletion with sync propagation.
- Build info display in About page.
- Open recordings folder from UI.

## [0.3.0] - 2026-01-10

### Added
- **Online hotword sync** with Volcengine self-learning platform (bidirectional).
- Force-download hotwords from remote.
- Hotword sync diagnostics.
- LLM history context injection (optional — uses last N inputs for better correction).
- Hotkey permission checks on macOS.

### Improved
- Audio device listing with current default indication.
- Error handling for hotword service responses.

## [0.2.0] - 2026-01-07

### Added
- **Global hotkey system** with push-to-talk and hands-free modes.
- **Audio capture** with Opus encoding (OggOpus, 16 kHz mono).
- **HUD overlay** — real-time transcription display, mode indicators, countdown timer.
- **Multi-provider LLM architecture** — Volcengine (Doubao) and OpenAI support.
- Tray icon with show/quit menu.
- Preferred audio input device selection.
- ASR final-result fallback timeout.
- Application icon and branding.
- Windows and macOS cross-platform build support.

## [0.1.0] - 2026-01-04

### Added
- Initial release — core voice input pipeline.
- **Volcengine ASR** (Doubao Speech) — streaming speech recognition with hot-word boosting, ITN, punctuation, and DDC.
- **LLM correction** — post-ASR text correction with customizable prompt templates and `{{DICTIONARY}}` placeholder.
- **Text injection** — clipboard-based paste (with backup/restore) and simulated typing (Windows SendInput, macOS enigo).
- **Dictionary** — plain-text hot-word list sent to ASR and LLM.
- **Post-processing** — trailing punctuation removal, keyword substitution rules (exact/contains/regex).
- **History** — per-record storage with audio files, grouped by date, with playback and detail view.
- **Configurable retention policies** for text and audio.
- Vue 3 + TypeScript + Naive UI frontend.
- Tauri 2 (Rust) desktop shell.
