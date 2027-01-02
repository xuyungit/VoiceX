# VoiceX

English | [中文](./README.md)

VoiceX is a voice tool for macOS and Windows. Press a hotkey to dictate into any app, with optional AI correction or translation before the text appears at your cursor. Select text to hear the original, a translation or a summary.

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="assets/screenshots/en/main-window-dark.png" />
    <img src="assets/screenshots/en/main-window.png" alt="VoiceX Overview with real dictation and reading statistics" width="900" />
  </picture>
</p>

| HUD style | Recording | Live dictation | Waiting |
| :--- | :---: | :---: | :---: |
| **Enhanced** | <img src="assets/screenshots/hud-recording.png" alt="Enhanced recording ring" width="93" /> | <img src="assets/screenshots/en/hud-window.png" alt="Enhanced live transcript with confirmed words in white and pending words in gray" width="370" /> | <img src="assets/screenshots/hud-waiting.png" alt="Enhanced recognition indicator" width="93" /> |
| **Classic** | <img src="assets/screenshots/classic-hud-recording.png" alt="Classic recording ring" width="93" /> | <img src="assets/screenshots/en/classic-hud-window.png" alt="Classic live transcript with confirmed words in white and pending words in gray" width="370" /> | <img src="assets/screenshots/classic-hud-waiting.png" alt="Classic recognition indicator" width="93" /> |

These screenshots show the native macOS app. The first image uses real dictation and reading totals for all devices and this Mac. App usage, activity, history, devices, settings and HUD text are simulated.

## Highlights

- **Native desktop UI** — Built with Rust and GPUI for macOS and Windows. The interface, HUD and tray menu support English and Chinese. Choose light, dark or system appearance.
- **More than a dozen speech recognition engines** — switch between cloud and local engines to balance accuracy, latency, language coverage, and privacy.
- **One hotkey, three gestures** — tap for hands-free dictation, hold for push-to-talk, double-tap to translate.
- **Two HUD styles** — Enhanced shows a waveform and Classic uses a strip of light to indicate volume. In a live transcript, white words are confirmed and gray words may still change.
- **LLM post-processing** — optionally have an LLM correct or translate the result, with customizable prompts that use your dictionary.
- **Read aloud** — listen to the original, a translation or a summary of text selected in any app, with sentence-by-sentence captions.
- **Smart text input** — paste through the clipboard (your clipboard is restored afterwards) or simulate typing, configurable per app.
- **History & statistics** — browse every dictation by date, edit the final text, replay audio, and re-transcribe with another engine.
- **Cross-device sync** — a self-hosted sync server shares history across your computers.

## Install

Download the latest version from [GitHub Releases](https://github.com/xuyungit/VoiceX/releases/latest).

**macOS (Apple Silicon and Intel)**

1. Choose `VoiceX_x.y.z_aarch64.dmg` for Apple Silicon or `VoiceX_x.y.z_x86_64.dmg` for Intel if available in the release. Open the disk image, drag VoiceX into Applications and launch it from there.
2. The app is signed with a local certificate and not notarized by Apple, so macOS blocks the first launch. Click **Open Anyway** under **System Settings → Privacy & Security**, or run:

   ```bash
   xattr -dr com.apple.quarantine /Applications/VoiceX.app
   ```

**Windows (x64)**

Run `VoiceX_x.y.z_x64-setup.exe`. If SmartScreen warns about an unrecognized app, choose **More info → Run anyway**. If you previously installed the MSI, uninstall it and install the EXE to receive in-app updates.

**In-app updates**

Check for updates in About or the tray menu. Official builds try the download mirror first. Once VoiceX has verified the package signature, you can install the update offline. Installation checks that dictation, reading and history processing have finished. Bundled local recognition engines update with the app. Downloaded models are kept.

When upgrading from 0.23.1, the GPUI app uses your existing settings, history and recording folder. Quit the old app before opening the new one. If you never set a recording hotkey, check **Input → Hotkeys**. VoiceX uses **F8** when no shortcut is saved.

## First launch

### 1. Grant permissions

VoiceX needs system permissions to hear you and type for you. While any are missing, Overview shows a **Finish setting up VoiceX** card and the Overview item in the sidebar gets an orange dot:

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="assets/screenshots/en/permission-setup-dark.png" />
    <img src="assets/screenshots/en/permission-setup.png" alt="Overview permission card listing Microphone, Accessibility and Input Monitoring" width="900" />
  </picture>
</p>

On macOS VoiceX needs three permissions:

| Permission | Used for | How to grant |
|---|---|---|
| **Microphone** | Recording your voice | Click **Allow** and accept the system prompt |
| **Accessibility** | Making the hotkey work and typing into other apps | Click **Grant** and drag VoiceX into the list |
| **Input Monitoring** | Noticing the hotkey while you are in other apps | Click **Grant** and drag VoiceX into the list |

**Grant** opens the matching page in System Settings, moves the VoiceX window out of the way, and shows a small window below System Settings. **Drag the VoiceX icon into the System Settings list**, confirm with Touch ID or your password if asked, and make sure the switch is on:

<p align="center">
  <img src="assets/screenshots/en/permission-guide.png" alt="Drag helper: drag the VoiceX icon into the Accessibility list" width="420" />
</p>

Once the permission is on, the helper closes, VoiceX comes back, and the hotkey works right away, with no restart.

- If VoiceX is already in the list, just turn its switch on.
- If the switch is on but nothing works (for example after reinstalling), remove VoiceX with **−** below the list and drag it in again.
- In rare cases the card asks you to **Restart VoiceX**; click the button to finish.

Windows needs no extra permissions. The card appears only if Windows has turned off microphone access: click **Open Settings** and, under **Settings → Privacy & security → Microphone**, turn on **Microphone access** and **Let desktop apps access your microphone**.

After setup, you can review permissions and enable **Open at login** under **General**.

Under **General → Overlay**, choose **Classic** or **Enhanced** and optionally turn on **Translucent**. Click **Preview** to see dictation and reading without recording audio or typing into an app.

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="assets/screenshots/en/general-settings-dark.png" />
    <img src="assets/screenshots/en/general-settings.png" alt="General settings for startup, HUD style and system permissions" width="900" />
  </picture>
</p>

### 2. Choose a speech recognition engine

In **Models & Services**, choose **Cloud services → Add connection** or download an offline model under **Local models**. Then select an [engine](#speech-recognition-engines) in **Speech recognition**. Click a feature under **Selected for** to open its settings. For an unused connection, choose **Assign to…** and confirm the change on the feature page.

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="assets/screenshots/en/cloud-services-dark.png" />
    <img src="assets/screenshots/en/cloud-services.png" alt="Cloud services with the Add connection button, supported features and current uses for each connection" width="900" />
  </picture>
</p>

For polishing or translation, choose a model in **Models & Services → Default language model** and enable the feature in **Polish & Translate**.

### 3. Start dictating

Check or change the recording hotkey under **Input → Hotkeys**. The example uses **F8**. Place the cursor in a text field, tap the hotkey to start speaking and tap it again to finish.

If your Mac’s top row controls brightness or media by default, press **Fn + F8**. If it sends standard function keys by default, press **F8** directly. VoiceX recognizes both as **F8**. This applies to F1–F12, including previously recorded shortcuts, and preserves other modifiers.

## Interaction modes

One hotkey, three gestures:

| Gesture | Mode | Behavior |
|---|---|---|
| **Tap** (press & release) | Hands-free | Records until you tap the hotkey again or reach the maximum duration; no need to hold anything. |
| **Hold** (press & hold) | Push-to-talk | Records while the hotkey is held; release to finish. |
| **Double-tap** | Translate | Like hands-free, but an LLM translates the result to English (requires an LLM). |

The hold threshold and double-tap window are adjustable. Press **Escape** at any time to cancel and discard.

In the Enhanced HUD, a gold waveform tells you that translation mode is active as you speak.

<p align="center">
  <img src="assets/screenshots/en/hud-translate.png" alt="Translation mode with a gold waveform and Chinese source text" width="203" />
</p>

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="assets/screenshots/en/input-settings-dark.png" />
    <img src="assets/screenshots/en/input-settings.png" alt="VoiceX Input settings with hotkeys, gesture timing, and microphone options" width="900" />
  </picture>
</p>

Enable **Mute while recording** under **Input → Recording** to mute the default system output while you dictate and restore it afterwards. Only the mute switch changes, not the volume, and players keep playing, so music no longer leaks into the microphone. Devices that were already muted are left alone; outputs that cannot be muted by software (such as HDMI on macOS) are flagged on the settings page.

Choose your preferred microphone under **Input → Recording**. If it is disconnected when you start recording, VoiceX temporarily uses the system default. After you reconnect it, VoiceX switches back on the next recording.

## Reading, translation and summaries

Select text in **any application** and press a hotkey to hear it:

| Hotkey (configurable) | What it does |
|---|---|
| **⌥⌘R** Read (Windows: Ctrl + Alt + Win + R) | Reads the selection aloud |
| **⌥⌘T** Translate and read (Windows: Ctrl + Alt + Win + T) | An LLM translates the selection into the target language (English by default), then it is read aloud. Text already in the target language is tidied, not translated |
| **Read summary** (off by default, no shortcut assigned) | Enable in Reading settings, then choose **Read Summary** in the tray or assign a shortcut. VoiceX generates and reads a script in your chosen language and level of detail |

All three modes prefer the selection. If there is no selection or the app cannot provide it, VoiceX can use the current clipboard text when enabled. The HUD indicates the source before playback. Press any reading shortcut, **Escape**, or **Stop Reading** in the tray to stop generation or playback.

**Summary language** matches the app language by default and is independent of translation reading. You can also select **Match source language** or choose a specific language. Only **Match source language** reads short, plain messages directly. Otherwise the model writes the script in the target language, preserving the details of short messages.

**Read summary** defaults to Standard, retaining main points, evidence and important qualifications. Choose Brief or Detailed to change the depth. If a model rejects a long input for exceeding its context limit, VoiceX may extract facts in parts before preparing one script. A failed summary stops playback. Check important figures against the original as models can miss details.

All three prompt editors start collapsed. Expand **Summary prompt** to edit the template, preview the complete prompt including the language instruction, or restore the default. Keep `{{DETAIL}}` to include the selected level or remove it to control length yourself. For documents split into parts the template governs the final script. Summary templates stay on this device.

In this example, **Reading → Summary** uses Gemini. The other features keep the default language model.

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="assets/screenshots/en/summary-reading-settings-dark.png" />
    <img src="assets/screenshots/en/summary-reading-settings.png" alt="Summary settings with the app language, standard detail and a separate Gemini model" width="900" />
  </picture>
</p>

Under **Reading → Voice**, choose a speech engine and voice and turn on **Captions while reading**. Engines that report progress can show a large caption for each sentence. When captions are off or you use the default macOS voice, a compact indicator shows playback.

<p align="center">
  <img src="assets/screenshots/en/reading-caption.png" alt="Current sentence during playback" width="645" />
  <img src="assets/screenshots/hud-speaking.png" alt="Compact reading indicator" width="182" />
</p>

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="assets/screenshots/en/reading-settings-dark.png" />
    <img src="assets/screenshots/en/reading-settings.png" alt="Voice settings with the same voice reading Chinese at 1.30× and English at 1.00×" width="900" />
  </picture>
</p>

Under **Reading → Voice**, choose a single voice or match voices to the spoken language. Plain reading keeps the source language. Translations and summaries follow these settings by default. You can also choose a voice for each target language on the corresponding tab. Each speech model remembers its own choices.

Each model has a default speed. Select the speed next to a voice to adjust it and hear a preview. A multilingual voice can read Chinese at 1.30× and English at 1.00×. Translations and summaries use the speed for the spoken language. Blue values indicate custom speeds. Expand **Custom speeds** on the **Voice** tab to review or remove them.

VoiceX remembers volume per engine. If older connections have different speeds, models without a custom default keep those values. You can choose **Unify legacy speeds** and restore the original values later.

Under **Reading → Read**, set the shortcut and text limit. Optional cleanup applies only to plain reading. Turning it off keeps your model and prompt. Use **Voice settings** to adjust the shared voice, then return to this tab.

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="assets/screenshots/en/plain-reading-settings-dark.png" />
    <img src="assets/screenshots/en/plain-reading-settings.png" alt="Read tab with voice summary, shortcut, text limit and optional cleanup" width="900" />
  </picture>
</p>

Under **Reading → Translate**, choose the target language and voice, and decide whether to copy the translation or save it in history. Translation, summaries and cleanup can each use the default language model or a separate model.

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="assets/screenshots/en/translate-reading-settings-dark.png" />
    <img src="assets/screenshots/en/translate-reading-settings.png" alt="Read translation with target language, voice, history and the default translation model" width="900" />
  </picture>
</p>

| | Detail |
|---|---|
| **What is read** | The selected text, read directly where possible; otherwise VoiceX simulates a copy and restores your clipboard afterwards (the "compatibility mode" Safari and VS Code need). Password fields and content a password manager hides are never read |
| **Captions** | On by default. Captions appear in up to two lines above the Dock or taskbar. The font shrinks only when needed to show the full text. The default macOS voice shows the compact HUD. Choose a specific system voice for sentence captions |
| **Translate and read** | Optional voices per target language. A failed translation is reported on the HUD and **never falls back to reading the untranslated text**. Source and translation are kept in local history by default (no audio, not synced), and the translation can also be copied to the clipboard |
| **Length limit** | Set the input limit on each reading tab. Choose unlimited or 4K–128K characters (spaces and line breaks count; 1K = 1000 characters). The defaults are unlimited for plain reading, 16K for translation and 32K for summaries. Text over the limit is reported on the HUD rather than truncated; tidy-before-reading uses the plain-reading limit |
| **Tidy before reading** (optional) | An LLM strips Markdown, HTML markup, and links first so only the prose is read; tables copied from web pages are read as sentences. If tidying fails, the original is read |
| **Yields to dictation** | Starting dictation stops reading, so the microphone never records the speech |

**Speech engines:**

- **System voice** (macOS only): offline with no setup; by default the voice from System Settings → Accessibility → Spoken Content.
- **NeuTTS Mini 1 (local)** runs on Apple silicon Macs and Windows x64 PCs with AVX2, FMA and F16C. Download the runtime, base model and language packs under **Models & Services → Local models**, then select a primary voice in **Reading** for offline use. Its 22 voices cover Chinese, English, Japanese, Korean, German, French, Spanish, Portuguese and Italian. Chinese, Japanese and Korean can use a separate voice for English passages. Japanese also requires the Open JTalk dictionary.
- **Qwen3-TTS (local MLX)** runs on Apple silicon with macOS 15 or later. For first-time setup, select Qwen3-TTS under **Models & Services → Local models** and click **Download required files**. Once the download finishes, select Qwen3-TTS and the installed model size in **Reading**. Both sizes share the [runtime and preset voices](https://github.com/xuyungit/VoiceX/releases/tag/mlx-tts-runtime-0.2.4-local.language) and the speech decoder. VoiceX downloads model weights from Hugging Face. The first download is about 2.54 GB or 4.57 GB. Speech synthesis works offline after installation.
  - Choose from [nine voices](assets/config/reading/qwen_mlx_voices.json) covering Mandarin, Beijing and Sichuan dialects, English, Japanese and Korean. You can let the model detect the language or choose it yourself. Both sizes offer Technical (default) and Natural styles at 0.8× to 1.5× speed, with 1.2× as the default. Select Custom on 1.7B to enter voice instructions.
  - You can also download or remove each model separately under **Local models**. Keep the shared runtime and decoder if you use either model.
- **Microsoft Edge online speech**: no account or key; the default on Windows.
- **AssemblyAI TTS 1.1** can share a connection with speech recognition. Choose from 46 voices, with Hongbin (Mandarin) selected by default. The language follows the voice unless you select one explicitly. Adjust playback volume and set the speed from 0.5× to 2×. Local speed adjustments also apply to MP3 exports. Captions use [word timings](https://www.assemblyai.com/docs/tts/word-boundaries) to show the current sentence or part of a long sentence. If timings are unavailable, captions show the full passage being synthesized.
- **Deepgram** can use your speech recognition connection or a separate one. In **Reading**, each model remembers its own reading and translation voices. Previews use the selected voice’s language. Captions show the current audio segment. You can adjust playback volume and set speed from 0.5× to 2× for playback and MP3 export. VoiceX asks Deepgram [to discard the text and audio](https://developers.deepgram.com/trust-security/your-data).
  - **[Aura-2](https://developers.deepgram.com/docs/tts-models)** is the default model. Choose from [92 voices](assets/config/reading/deepgram.json) in English, Spanish, German, French, Italian, Dutch and Japanese. The default is Thalia (US English). Speed is adjusted locally.
  - **[Flux TTS](https://developers.deepgram.com/docs/flux-tts/voices)** offers [356 voices](assets/config/reading/deepgram_flux.json), including Haoran (Mandarin, the initial selection), Yawen (Taiwanese Mandarin) and Manlok (Cantonese). Chinese is in early access. Write numbers, dates and abbreviations as you want them spoken. VoiceX uses native speed control and adjusts locally when the requested speed falls between steps or outside the supported range.
- **OpenAI** generates AI speech via the [Realtime API](https://developers.openai.com/api/docs/guides/text-to-speech). Select an existing official OpenAI connection in **Reading** or add one in **Models & Services**. Reading, speech recognition and language models can share a connection or use separate ones. The default is `gpt-realtime-2.1-mini` with `marin`. You can also select `gpt-realtime-2.1`. Choose from 10 voices, set a reading style, adjust playback volume and change speed locally from 0.5× to 2×. Captions show the current audio segment.
- **Google Gemini** supports [Gemini 3.8 Flash-Lite TTS and Flash TTS](https://aistudio.google.com/docs/speech-generation). The defaults are Flash-Lite and the Kore voice. Both models share 30 preset voices. Use **Reading style** to describe the delivery, such as “calm and slightly slower”. Reading and speech recognition can use the same Gemini connection from **Models & Services** or separate connections. Changing or clearing a connection’s API key affects both features only when they share that connection.
- **Volcengine Doubao Seed-TTS** (3.0 by default, with 2.0 also available. Enable the selected model in the API key’s project. Each version remembers its own voices), **Alibaba Cloud Model Studio** (Qwen-Audio 4, 3.1 and 3.0, Qwen3-TTS dialect voices, CosyVoice), **Xiaomi MiMo**, **DeepSeek**, **Microsoft Azure Speech**.

**Local playback speed.** Gemini, MiMo, DeepSeek and NeuTTS support 0.80× to 1.50× in steps of 0.05×. At 1.00×, VoiceX plays the original audio. At other speeds, it preserves pitch while adjusting playback locally. Previews and all three reading modes use the same playback controls. Gemini and MiMo MP3 exports keep the original speed and do not accept `--speed`.

**Captions follow playback.** Edge, Azure Speech, AssemblyAI, Doubao Seed-TTS 2.0 and 3.0, Qwen-Audio 3.0, 3.1 and 4, and CosyVoice v3 and v3.5 use timestamps to show the current sentence. A specific macOS voice reports the current text range directly. Long sentences can appear a phrase at a time. When a language, voice or engine provides no timing data, captions show the current audio segment.

Cloud engines stream audio; startup time varies by provider and network, and long selections are synthesized in pieces. Voice and supported controls are saved per engine and can be previewed; some Alibaba Cloud models also accept a one-line description of the speaking style.

Edge needs no key. With a saved speech key, Reading settings can look up Azure voices for the selected region or custom voices for the active Alibaba Cloud Qwen-Audio or CosyVoice model. For Azure and supported Alibaba Cloud models, choose **Custom voice** at the end of the reading or translation voice list to enter a voice ID.

VoiceX caches these three services’ voice lists locally for 24 hours, even across engine switches and restarts. When you return after the cache expires, you can keep choosing voices while the list updates in the background. Use Refresh to query again at any time. Voice lookup sends no reading text.

DeepSeek ASR and TTS share the DeepSeek LLM API key.

**Windows:** there is no system voice, so Edge online speech is the default. Apps running as administrator cannot be read unless VoiceX also runs as administrator.

### How this differs from macOS "Speak selection"

macOS has a built-in equivalent (System Settings → Accessibility → Spoken Content, Option + Esc by default). The two can coexist, and the default hotkeys do not collide. VoiceX differs in that:

- **It can use cloud voices.** The built-in feature only uses local voices, and every local Chinese voice available to third-party apps is the compact tier; the built-in feature sounds better by default because it uses Siri voices, which third-party apps cannot use.
- **Settings are saved per engine**, with a preview so you can listen before deciding.
- **It shares one hotkey system with dictation**, so conflicts are flagged on the settings page.

The built-in feature does things VoiceX does not: word-by-word highlighting, and working in places such as the login window.

### Export MP3 from the command line

`voicex-tts` turns a text or Markdown file into an MP3 using the desktop app's saved speech engine, voice, and LLM settings. Desktop installers and updates omit this optional tool. From the repository root, build it separately or run it from source.

```bash
# Build target/release/voicex-tts (voicex-tts.exe on Windows)
cargo build --locked --release -p voicex-gpui --bin voicex-tts

# Use Edge online speech directly, without an LLM
cargo run -p voicex-gpui --bin voicex-tts -- notes.md --tts edge --no-llm

# Export the original text with AssemblyAI at 1.25×
cargo run -p voicex-gpui --bin voicex-tts -- notes.md --tts assemblyai --voice aai-hongbin --speed 1.25 --no-llm -o notes.assemblyai.mp3

# Export English text with Deepgram’s Thalia voice
cargo run -p voicex-gpui --bin voicex-tts -- notes.md --tts deepgram --voice aura-2-thalia-en --no-llm -o notes.deepgram.mp3

# Export Mandarin text with Haoran on Deepgram Flux
cargo run -p voicex-gpui --bin voicex-tts -- notes.md --tts deepgram --tts-model flux --voice flux-haoran-zh --no-llm -o notes.flux.mp3

# Export at 1.25× using the OpenAI connection selected in Reading
cargo run -p voicex-gpui --bin voicex-tts -- notes.md --tts openai --tts-model gpt-realtime-2.1-mini --voice marin --speed 1.25 --no-llm -o notes.openai.mp3

# Read the original text with Gemini Flash. For Flash-Lite, use gemini-3.8-flash-lite-tts.
cargo run -p voicex-gpui --bin voicex-tts -- notes.md --tts gemini --tts-model gemini-3.8-flash-tts --voice Kore --no-llm -o notes.gemini.mp3

# Translate to English with the configured reading LLM and save the prepared text
cargo run -p voicex-gpui --bin voicex-tts -- notes.md --translate --to en --save-text notes.en.txt -o notes.en.mp3
```

Exports use the desktop app’s voice and speed settings for the source language. With `--translate`, VoiceX uses the target language and gives priority to its translation voice. Use `--voice` or `--speed` to override either setting for one export. Gemini and MiMo adjust speed only during playback, so their MP3 exports do not support `--speed`.

The output defaults to the input filename plus `.mp3` (such as `notes.md.mp3`); see `--help` for all options. If the desktop app uses the system voice, export uses Edge instead. For DeepSeek, NeuTTS and local Qwen3-TTS, select a different engine with `--tts` to export MP3. The target file is replaced only after synthesis succeeds, so a failed export keeps any existing file.

### Where the text goes

- On macOS the default **system voice synthesizes speech on your Mac**. On Windows the default Edge online speech sends the text to Microsoft's online service.
- With a cloud engine selected, **the text being read is sent to that provider** for synthesis; the settings page says so.
- Translation, summaries and tidying send the selection or current clipboard text to the reading LLM. Cloud voices receive the generated script. Short direct reads skip the LLM and send the original to the selected voice.
- Plain reads and summaries store **no** text or audio. Translate-and-read keeps the source and translation in local history by default (this can be switched off), never uploaded by sync. Logs record lengths, the target app, and error codes, never the text.

## Speech recognition engines

Choose an engine and model under **Speech recognition**. Use the help icons to check what each setting does.

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="assets/screenshots/en/asr-settings-dark.png" />
    <img src="assets/screenshots/en/asr-settings.png" alt="Speech recognition with a Soniox real-time model, hotword switch, language hint and Test recognition button" width="900" />
  </picture>
</p>

| Engine | Mode | Notes |
|---|---|---|
| Volcengine (Doubao Speech) | Cloud realtime (default) / realtime two-pass / after recording | Optimized for Chinese. Supports hot words, number formatting, and punctuation |
| Google Cloud Speech-to-Text V2 | Cloud realtime | Uses `chirp_3` with multilingual recognition and phrase boost |
| Fun-ASR Realtime | Cloud realtime | Alibaba Cloud Model Studio; low latency; some models use the dictionary as context |
| Qwen (Model Studio ASR) | Cloud realtime streaming (default) / realtime with refinement / after recording | Qwen Audio requires a Model Studio workspace ID or a full workspace endpoint. It supports hotword weights and realtime context. Post-recording refinement defaults to off. Batch and realtime with refinement are limited to 5 minutes per recording |
| AssemblyAI | Cloud realtime | Dictation returns the full transcript on release, up to 20 minutes. [Live preview](https://www.assemblyai.com/docs/dictation/live-preview) is billed separately and off by default. Two STT 3.7 realtime models are also available |
| Google Gemini | Cloud realtime / after recording (default) | Both dedicated realtime transcription models support recordings up to 10 minutes. `gemini-3.8-live` and `gemini-4-live` may return text only after recording and incur audio output charges. 4 Live missed words at the end in testing |
| Cohere | After recording | 14 selectable languages, with auto-detection on Transcribe 2 / Nano |
| [Deepgram](https://developers.deepgram.com/reference/speech-to-text/listen-streaming) | Cloud realtime | Defaults to Chinese. Choose Multilingual on Nova-3 to select [language hints](https://developers.deepgram.com/docs/nova-3-language-prompting). Leave them unchecked for automatic detection. Nova-2 multilingual covers only English and Spanish. VoiceX requests [zero retention of audio and transcripts](https://developers.deepgram.com/trust-security/your-data) |
| Soniox | Cloud realtime | Uses Ogg Opus for live dictation and history retranscription. Supports hot words and optional [language hints](https://docs.soniox.com/stt/concepts/language-hints). Leave all unchecked for automatic detection. Preserves saved V4 and V5 settings |
| StepAudio (StepFun) | After recording | Recordings up to 30 minutes |
| Xiaomi MiMo | After recording | Detects the language by default. You can also choose Chinese or English |
| DeepSeek | After recording | Automatic language detection; up to 120 seconds and 8 MiB; no hotwords |
| [Baidu ASR](https://cloud.baidu.com/doc/SPEECH/s/rmwdj6ina) | Cloud realtime | `qianfan-asr-v1` streams text while you record. Requires a Baidu AI Cloud API Key and access to the realtime ASR preview |
| [Tencent Cloud ASR](https://cloud.tencent.com/document/product/1093/135476) | Cloud realtime | Enable Speech Recognition in Tencent Cloud and enter an App ID, Secret ID, and Secret Key. Hunyuan ASR 3.0 (`Hy-ASR`, up to 5 minutes per session) is the default. Upgrades migrate the Hunyuan preview and preserve an existing Chinese-English 2.0 selection (`16k_zh_en_2.0`). Use **Test recognition** to check the selected model |
| OpenAI | Cloud realtime / after recording (default) | `gpt-live-transcribe` shows text while you record. `gpt-transcribe` returns text after the audio is submitted. Both accept keywords and multiple language hints. Legacy models receive dictionary terms in the prompt |
| ElevenLabs | Cloud realtime (default) / after recording | Optional full-recording refinement after realtime. Sends the dictionary only after recording |
| [Coli](https://www.npmjs.com/package/@marswave/coli) | Local, offline, realtime (default) / after recording | SenseVoice / Whisper based. Install separately |
| Qwen3-ASR (local MLX streaming) | Local, offline, streaming | 0.6B 4-bit on Apple silicon with macOS 15 or later. Model and runtime downloaded on demand. |
| [TinyASR (local streaming)](https://github.com/dkaraush/tinyasr) | Local, offline, streaming | Download by language, including Mandarin, Cantonese, English, German and French |
| [X-ASR (local streaming)](https://k2-fsa.github.io/sherpa/onnx/x-asr/index.html) | Local, offline, streaming | Chinese and English with punctuation on Windows x64 and Apple Silicon Macs. Model and runtime download on demand. |
| Local ASR (transcribe.cpp) | Local, offline, after recording | Windows and Intel Macs (CPU) and Apple Silicon Macs (Metal), with bundled Silero VAD; see below |
| Qwen3-ASR (Local) | Local, offline, after recording | Apple Silicon Macs only; Alibaba's open-weight model, fully offline; see below |

### Built-in ASR model presets

The table lists the selectable presets in the [VoiceX model catalog](assets/config/asr/models.json) by recognition mode.

| Engine | Recognition mode | Default model | Other presets |
|---|---|---|---|
| Qwen | Realtime | `qwen-audio-3.1-asr-flash-message` | `qwen-audio-4-asr-streaming`, `qwen-audio-3.1-asr-flash-streaming`, `qwen-audio-3.0-asr-flash-streaming`, `qwen3-asr-flash-realtime` |
| Qwen | After recording | `qwen-audio-3.1-asr-flash` | `qwen-audio-4-asr`, `qwen3-asr-flash`, `qwen-audio-3.0-asr-flash` |
| Fun-ASR | Realtime | `fun-asr-realtime` | `fun-asr-realtime-2026-02-28`, `fun-asr-flash-8k-realtime`, `fun-asr-flash-8k-realtime-2026-01-28` |
| AssemblyAI | Realtime | Dictation | STT 3.7 Realtime, STT 3.7 Realtime Agent |
| Google Gemini | Realtime | `gemini-transcribe-live-1` | `gemini-3.5-transcribe-live`, `gemini-3.8-live`, `gemini-4-live` (experimental for dictation) |
| Google Gemini | After recording | `gemini-3.5-flash-lite` | `gemini-transcribe-1`, `gemini-3.1-flash-lite`, `gemini-3.5-transcribe` |
| Cohere | After recording | `cohere-transcribe-03-2026` | `cohere-transcribe-2.0`, `cohere-transcribe-2.0-nano`, `cohere-transcribe-arabic-07-2026` |
| Deepgram | Realtime | `nova-3` | `nova-2` |
| Soniox | Realtime | `stt-rt-v6` | |
| StepAudio | After recording | `stepaudio-3-asr-max` | `stepaudio-2.5-asr` |
| Xiaomi MiMo | After recording | `mimo-v2.5-asr` | |
| Baidu ASR | Realtime | `qianfan-asr-v1` | |
| Tencent Cloud ASR | Realtime | `Hy-ASR` | `16k_zh_en_2.0` |
| OpenAI | Realtime | `gpt-live-transcribe` | `gpt-transcribe`, `gpt-4o-transcribe`, `gpt-4o-mini-transcribe`, `whisper-1` |
| OpenAI | After recording | `gpt-transcribe` | `gpt-4o-transcribe`, `gpt-4o-mini-transcribe`, `whisper-1` |
| ElevenLabs | Realtime | `scribe_v3_live` | `scribe_v2_realtime` |
| ElevenLabs | After recording | `scribe_v3` | `scribe_v2` |

Doubao, Qwen, ElevenLabs, Soniox, and Coli are currently recommended, but results vary from person to person: pronunciation, wording, and domain vocabulary all play a part.

- Cloud engines require credentials from their provider. Realtime recognition follows your system proxy settings.
- Models a provider retires are removed from the presets. Saved settings move to the provider's corresponding model automatically; those that cannot be moved safely are kept and flagged on the settings page so you can choose another.
- **AssemblyAI** supports US (default) and EU connections in **Models & Services**. Recognition and TTS 1.1 can share a connection or use separate ones. Dictation is the default. For live text, enable Dictation live preview or choose `assemblyai-stt-3-7-realtime` or `assemblyai-stt-3-7-realtime-agent`. All three accept language hints such as `zh,en` and dictionary terms.
- **Deepgram** receives dictionary terms during dictation and history retranscription when enabled. **Test recognition** omits the dictionary. [Nova-3](https://developers.deepgram.com/docs/keyterm) preserves each line as a term or phrase and [costs extra](https://deepgram.com/pricing). To stay within the 500-token limit, VoiceX considers the first 100 unique entries in order and budgets 500 UTF-8 bytes, counting one extra byte per entry. Entries that do not fit are skipped. [Nova-2](https://developers.deepgram.com/docs/keywords) splits on whitespace, skips words containing a colon and sends up to 100 unique words within 2,000 bytes. Put important terms first.
- Coli accepts an absolute SenseVoice model directory or ONNX file path in **Models & Services → Local models**, with its matching `tokens.txt` alongside the model. Leave it empty to keep coli's default. Custom models and language selection require coli **0.0.20 or later** and apply to realtime, Batch, and SenseVoice final refinement; Whisper is unaffected. Download custom models yourself. The `2025-09-09` model focuses on Cantonese and does not support punctuation.

### Local offline recognition (Windows & macOS)

TinyASR, X-ASR and Qwen3-ASR (MLX) stream text as you speak. The transcribe.cpp and qwen-asr CLI options transcribe the recording after you release the hotkey. All of these options process audio on your device.

#### 1. Local ASR (transcribe.cpp — Windows & macOS)

Cross-platform offline recognition for **Windows x64 and Intel Macs (CPU)** and **Apple Silicon Macs (Metal)**. VoiceX bundles the `transcribe.cpp` shared libraries and Silero VAD speech detector (and the required Visual C++ runtime DLLs on Windows); no path, CLI tool, or GPU driver setup is needed.

Under **Models & Services → Local models**, select **ASR · Local ASR (transcribe.cpp)**, then choose a model and download source. After downloading, click **Go to speech recognition** and select the installed model. Downloading alone keeps your current service.

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="assets/screenshots/en/local-models-dark.png" />
    <img src="assets/screenshots/en/local-models.png" alt="Local models tab showing an installed transcribe.cpp model, download source and link to speech recognition" width="900" />
  </picture>
</p>

- **Qwen3-ASR 0.6B (Q4_K_M, recommended)**: about 590 MB, smaller and faster; **Qwen3-ASR 0.6B (Q8_0)**: about 850 MB, higher quantization precision.
- **HF Mirror (China mirror) and Hugging Face** serve identical GGUF files verified with SHA-256. Supports pause/resume across restarts and switching sources after pausing.
- Prewarms the runtime and model in the background while recording and unloads the model after 5 idle minutes by default. You can change the interval or select **Keep loaded**. Silero VAD trims silence, and long speech is chunked automatically.
- Supports force-language selection (defaults to Chinese, with English and Auto available) and dictionary biasing (enabled by default).
- Models are stored separately from legacy `Qwen3-ASR (Local)` models. Engine updates ship with VoiceX while downloaded models are preserved.

#### 2. Qwen3-ASR (Local — Apple Silicon Macs only)

VoiceX bundles the `qwen-asr` engine. It runs on Apple Silicon Macs and does not use a system installation.

Choose **Models & Services → Local model → Qwen3-ASR (Local)**, select a model and download source, then download it:

- **0.6B (recommended)**: about 1.88 GB; **1.7B**: about 4.70 GB. First recognition creates additional cache files. Settings show total space used by the model, cache and partial download.
- **ModelScope and Hugging Face** provide identical models. Pause and resume across app restarts, or pause to switch sources and continue. Completed files are verified with SHA-256.
- Use “More” to download again, clear a partial download, or delete a model and its cache. A working model is kept until its replacement is fully downloaded.
- Engine updates ship with VoiceX. VoiceX keeps downloaded models across app updates and does not check for model updates separately.

Previously configured model directories are not imported automatically; download the model you need in Settings.

Force Language defaults to Chinese; auto-detect can switch to English mid-sentence. Dictionary biasing is enabled by default and passes up to 60 entries in the prompt. Text appears after releasing the hotkey. Spoken numbers are not automatically converted to digits.

#### 3. X-ASR (local streaming on Windows x64 and Apple Silicon Macs)

Select **Models & Services → Local model → X-ASR (local streaming)** and click **Download model**. VoiceX downloads the bilingual INT8 model with punctuation and 160 ms chunks plus the sherpa-onnx runtime from GitHub (about 142–143 MB total). Return to **Speech recognition**, select X-ASR, and click **Test recognition** to try the built-in sample offline. The bilingual model recognizes both languages automatically, including mixed speech. Its chunk size is fixed. The HUD shows live text and the same model finalizes it when recording stops.

Recording can start while the model loads. Dictation, recognition tests and history transcription share one X-ASR instance, so overlapping requests queue up. X-ASR buffers up to about 30 seconds of unprocessed audio. You can keep dictating as the model processes it. If more audio arrives while the buffer is full, VoiceX stops recording and prompts you to retry. Saved audio can be transcribed again from History.

Resume an interrupted download to continue installation. If extraction finished, VoiceX verifies the files locally and installs them without downloading the packages again. If the files are corrupt, download the model again.

X-ASR uses your existing dictionary by default and boosts matching terms locally. Entries may contain Chinese characters, English letters and spaces. X-ASR skips entire entries with unknown characters, digits or special symbols and leaves your dictionary intact. Use dictation to compare results with and without the dictionary. **Test recognition** omits dictionary hints.

**Advanced settings** include dictionary boost (default 2.5), CPU threads (1) and decoding paths (4). Reduce the boost if similar-sounding words get confused. Dictionary changes apply to the next session. Changing threads or paths reloads the model on next use.

**Unload when idle** defaults to 30 minutes. Choose 1 minute, 5 minutes, 15 minutes, 1 hour or **Keep loaded** to change it. The model loads on first use. The timer restarts after each session. Switching providers releases the model from memory. **More → Delete model** also removes the runtime. If you enable cloud correction or translation, the selected service still receives the transcript.

#### 4. Qwen3-ASR (local MLX streaming)

On Apple silicon with macOS 15 or later, select **Models & Services → Local model → Qwen3-ASR (local MLX streaming) → Download model and runtime**. VoiceX downloads the [runtime](https://github.com/xuyungit/VoiceX/releases/tag/mlx-asr-runtime-0.1.0) from GitHub and the [0.6B 4-bit model](https://huggingface.co/mlx-community/Qwen3-ASR-0.6B-4bit) and [DFlash weights](https://huggingface.co/wilsonzheng0327/Qwen3-ASR-0.6B-dflash) from Hugging Face. Allow about 1.02 GB for the download and 1.16 GB on disk. Installation is independent of the other engines. You can pause, resume or remove the entire installation.

This option targets Chinese speech with some English. Gray text can change. The preview interval defaults to 500 ms. Choose 200 ms for quicker updates or 1000 ms to reduce processing. Long dictations confirm text near pauses about once a minute. Stopping confirms the remaining text. These boundaries do not insert paragraph breaks.

Dictionary hints are off by default. When enabled, previews match the first 30 terms by pronunciation or spelling. **Advanced settings** controls how many preview tokens can be revised and whether to use only matched terms at confirmation. Recognition runs offline. Optional cloud correction and translation still receive the transcript.

#### 5. TinyASR (local streaming)

Open **Models & Services → Local model → TinyASR (local streaming)**, choose a language and download its pack. In **Speech Recognition**, select TinyASR and the language you want to use. Choose one language per recording. Simplified and Traditional Chinese share a pack, as do German and French. Deleting a pack removes every language it contains.

TinyASR updates the preview and confirms segments as you speak. It finishes the remaining audio when you release the hotkey. Long stretches of uninterrupted speech can increase memory use considerably. The model unloads after five idle minutes by default. You can adjust this in settings.

TinyASR's dictionary is off by default. Enable it in recognition settings to use native hotword boosting with a score of 1.3 for live dictation and history re-transcription. TinyASR checks the first 64 unique dictionary entries in order and boosts only those it can encode in 2 to 12 tokens. The recognition test in settings skips the dictionary.

## LLM

Add a connection in **Models & Services → Cloud services**. Open **Default language model** to choose a connection and model, adjust service tier and reasoning effort, or click **Refresh models** to fetch available models.

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="assets/screenshots/en/llm-settings-dark.png" />
    <img src="assets/screenshots/en/llm-settings.png" alt="Default language model settings with provider, model name, service tier, reasoning effort and usage by feature" width="900" />
  </picture>
</p>

In **Model name**, type a model ID directly or open the list and type to filter the choices.

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="assets/screenshots/en/model-choices-dark.png" />
    <img src="assets/screenshots/en/model-choices.png" alt="Editable model name with the list of choices open" width="300" />
  </picture>
</p>

| Provider | Default model |
|---|---|
| Volcengine (Doubao) | `doubao-seed-2-0-mini-260428` |
| OpenAI (or compatible) | `gpt-6-luna` |
| Qwen (Model Studio) | `qwen4-35b-a3b` |
| DeepSeek | `deepseek-flash` |
| Google Gemini | `gemini-3.5-flash-lite` |
| Anthropic (Claude, or any compatible endpoint) | `claude-haiku-5-5` |
| Custom | Any OpenAI- or Gemini-compatible endpoint |

Click a feature under **Usage** to open its settings in **Polish & Translate** or **Reading**. Choose **Customize** and save to assign a separate connection, model and parameters. Select **Use default** to follow the default again. Each feature keeps its own prompt.

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="assets/screenshots/en/polish-settings-dark.png" />
    <img src="assets/screenshots/en/polish-settings.png" alt="Polish &amp; Translate with separate model and prompt controls for dictation correction and translation" width="900" />
  </picture>
</p>

- **Correction** — fixes recognition errors using your dictionary, with customizable prompts (`{{DICTIONARY}}` inserts the word list).
- **Translation** — double-tap the hotkey to translate the result to English.
- **Test model** — sends one real correction request with the current provider and model so you can check speed, reasoning parameters, and quality.
- **Recent input context** — optionally passes your last five inputs as reference, preferring edited versions.
- **Lowest reasoning by default** — short corrections gain nothing from "thinking", so it is turned down to save time; the test report shows the parameters sent. A reply cut off at the output limit is reported as an error instead of being used.

## Dictionary and replacement rules

On the **Hotwords** page, type a term and press Enter to add it. Click × next to a term to remove it.

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="assets/screenshots/en/dictionary-dark.png" />
    <img src="assets/screenshots/en/dictionary.png" alt="Example hotwords" width="684" />
  </picture>
</p>

- **Dictionary** — Turn on **Use hotwords / dictionary for this provider** on the **Speech recognition** page to send the dictionary as recognition hints. The switch is saved per engine and starts off for AssemblyAI, Deepgram, Google Gemini and Tencent Cloud ASR. AssemblyAI accepts up to 100 terms totaling at most 8,000 characters. The switch is unavailable for Baidu ASR, Cohere, Xiaomi MiMo, DeepSeek, and Coli. LLM correction uses the dictionary independently.
- **Tencent Cloud hotwords** — with the dictionary enabled, VoiceX sends up to 128 terms per session for both Hunyuan ASR 3.0 and the Chinese-English large model 2.0. Each term can have up to 30 characters, including up to 10 Chinese characters. Terms containing whitespace, commas, or vertical bars are skipped.
- **Replacement rules** — exact, contains, or regex rules applied to the text before it is typed; exact matches ignore trailing punctuation.
- **Text formatting** — trailing punctuation is removed from short sentences with an adjustable length threshold, with an option to remove extra blank lines.

## Text input

- Paste through the clipboard (your clipboard is restored afterwards) or simulate typing.
- In typing mode, VoiceX pastes the entire result if it contains line breaks or tabs, with or without AI polishing.
- Configure per app: keep pasting in ordinary text fields and switch to typing in editors that handle paste differently.
- Text goes to the app in front when typing starts, so you can switch apps while recognition runs.

## History & statistics

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="assets/screenshots/en/history-dark.png" />
    <img src="assets/screenshots/en/history.png" alt="VoiceX History with demo dictations grouped by date" width="900" />
  </picture>
</p>

- Browse every dictation by date: click a row to view details, replay audio, copy, and compare the original recognition with the LLM-corrected text.
- Search all history stored on this device, including source text, output, and your edits. Space-separated keywords must all match; English matching is case-insensitive. Filter by dictation, translated dictation, translate-and-read, failed recognition, or target app. Matches are highlighted and the usual record actions remain available.
- Edit the final text directly. VoiceX marks the entry as "Edited" and copies your edit. To share edits across devices, turn on both **Also sync dictation history** and **Sync edited versions** in **Sync**.
- Turn on **Track edits after dictation** under Input to briefly watch for your follow-up edits in supported apps and compare both versions under **History → Edits** (off by default).
- Translate an entry into English and copy the translation.
- When you re-transcribe a recording, choose a speech service and model for that recording. You can also choose a model for AI correction or, for translated dictation, English translation. Compare the results or insert the text into the active app. Your usual dictation settings stay the same.
- Recordings whose recognition failed are kept so you can retry later instead of dictating again.
- Keep text and audio for 7 / 30 / 180 / 365 days or forever.
- In **Overview**, select **All devices** to compare totals with this device, or **This device** to see local usage alone. **Activity & Apps** shows 52 weeks of dictation activity, the app breakdown and model usage.

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="assets/screenshots/en/overview-insights-dark.png" />
    <img src="assets/screenshots/en/overview-insights.png" alt="VoiceX Overview Activity & Apps showing 52-week dictation heatmap and target app distribution (demo data)" width="900" />
  </picture>
</p>

## Cross-device sync

Pair devices under **Settings → Sync** to share end-to-end encrypted statistics, dictation history and edits. Dictionary words, replacement rules and custom prompts each have a separate switch, off by default on every device. Enabling a category merges existing content. Conflicting rules for the same input pause until you choose a version in Sync settings. Recordings and API keys stay on the device. [Self-hosting guide](./sync-server/README.md)

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="assets/screenshots/en/sync-settings-dark.png" />
    <img src="assets/screenshots/en/sync-settings.png" alt="Example sync settings with sync scope, status and two paired devices" width="900" />
  </picture>
</p>

## Known limitations

- The macOS installers are specific to each architecture and are not notarized by Apple. In-app updates match the architecture of the installed app.
- Local Qwen3-ASR is not available on Windows.

## Building from source

The native desktop client uses Rust and GPUI. Follow the [development guide](./docs/development.md), then run `cargo xtask lab` from the repository root for an isolated profile. Use `cargo xtask dev` to share the installed app's data and sync settings.

## License

This project is licensed under the [MIT License](./LICENSE). Third-party component licenses are listed in [THIRD_PARTY_LICENSES](./THIRD_PARTY_LICENSES).
