# VoiceX

[English](./README.en.md) | 中文

VoiceX 是一款适用于 macOS 和 Windows 的桌面语音工具。在任意应用里按下热键说话，识别结果会直接输入到光标所在处，也可以先由大模型纠错或翻译。选中文字后，还能朗读原文、译文或摘要。

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="assets/screenshots/zh/main-window-dark.png" />
    <img src="assets/screenshots/zh/main-window.png" alt="VoiceX 概览：听写与朗读的真实使用统计" width="900" />
  </picture>
</p>

| 悬浮窗样式 | 录音中 | 实时听写 | 等待识别 |
| :--- | :---: | :---: | :---: |
| **增强** | <img src="assets/screenshots/hud-recording.png" alt="增强录音光环" width="93" /> | <img src="assets/screenshots/zh/hud-window.png" alt="增强实时听写，白色为已确认文字，灰色为待定文字" width="278" /> | <img src="assets/screenshots/hud-waiting.png" alt="增强等待识别动画" width="93" /> |
| **经典** | <img src="assets/screenshots/classic-hud-recording.png" alt="经典录音光环" width="93" /> | <img src="assets/screenshots/zh/classic-hud-window.png" alt="经典实时听写，白色为已确认文字，灰色为待定文字" width="278" /> | <img src="assets/screenshots/classic-hud-waiting.png" alt="经典等待识别动画" width="93" /> |

截图来自 macOS 原生客户端。首图中听写和朗读的累计统计及本机对照取自实际使用。常用应用、活动分布、历史记录、设备、设置和悬浮窗内容均为模拟示例。

## 亮点

- **原生桌面界面** — macOS 和 Windows 版均使用 Rust 和 GPUI。界面、悬浮窗和托盘菜单支持中英文，主题可选浅色、深色或跟随系统。
- **十余种语音识别引擎** — 云端和本地引擎自由切换，兼顾准确率、延迟、语种和隐私。
- **一键多用** — 一个全局热键：轻点免提听写，长按按住说话，双击翻译。
- **两种悬浮窗样式** — 增强样式用波形显示音量，经典样式用光带。实时听写时，白色是已确认的文字，灰色部分还可能变化。
- **大模型后处理** — 可选让大模型纠错或翻译识别结果，提示词可自定义，并会参考你的词典。
- **选中朗读** — 在任意应用选中文字，听原文、译文或概要，支持逐句字幕。
- **智能输入** — 通过剪贴板粘贴（自动恢复原剪贴板）或模拟键入，可按应用分别设置。
- **历史与统计** — 按日期浏览每次听写，可编辑最终文本、回放录音、换引擎重新识别。
- **跨设备同步** — 自建同步服务器，多台电脑共享历史记录。

## 安装

从 [GitHub Releases](https://github.com/xuyungit/VoiceX/releases/latest) 下载最新版本。

**macOS（Apple Silicon 和 Intel）**

1. Apple Silicon 选择 `VoiceX_x.y.z_aarch64.dmg`，Intel Mac 选择 `VoiceX_x.y.z_x86_64.dmg`（以该版本发布的文件为准）。打开后把 VoiceX 拖到「应用程序」，再从那里启动。
2. 安装包使用本地证书签名，未经 Apple 公证，首次打开会被系统拦截。到 **系统设置 → 隐私与安全性** 点击「仍要打开」，或在终端执行：

   ```bash
   xattr -dr com.apple.quarantine /Applications/VoiceX.app
   ```

**Windows（x64）**

运行 `VoiceX_x.y.z_x64-setup.exe`。如果 SmartScreen 提示无法识别的应用，点击「更多信息 → 仍要运行」。以前通过 MSI 安装的用户需先卸载旧版，再安装 EXE，才能使用应用内更新。

**应用内更新**

正式版可在「关于」或托盘菜单检查更新。更新包优先从镜像下载，通过签名验证后可离线安装。安装前会确认听写、朗读和历史处理等工作已结束。内置的本地识别引擎随应用更新，已下载的模型会保留。

从 0.23.1 升级到 GPUI 版时，VoiceX 会沿用原来的设置、历史记录和录音目录。请先退出旧版再启动新版。如果从未设置过录音热键，请在「输入 → 热键」确认当前按键。新版在没有已保存热键时使用 **F8**。

## 首次启动

### 1. 授予权限

VoiceX 需要系统权限才能听到你的声音并替你输入。缺少权限时，概览页顶部会出现「完成 VoiceX 的权限设置」卡片，侧栏的「概览」旁也会显示一个橙色圆点：

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="assets/screenshots/zh/permission-setup-dark.png" />
    <img src="assets/screenshots/zh/permission-setup.png" alt="概览页的权限设置卡片：麦克风、辅助功能、输入监控" width="900" />
  </picture>
</p>

macOS 上需要三项权限：

| 权限 | 用途 | 怎么授予 |
|---|---|---|
| **麦克风** | 录音 | 点击「允许」，在系统弹窗中同意 |
| **辅助功能** | 让快捷键生效，并把文字输入到其他应用 | 点击「去授权」，把 VoiceX 拖进列表 |
| **输入监控** | 在其他应用中也能识别快捷键 | 点击「去授权」，把 VoiceX 拖进列表 |

点击「去授权」后，系统设置会直接打开对应的页面，VoiceX 主窗口暂时让开，系统设置下方出现一个小窗口。把其中的 VoiceX 图标**拖进系统设置的列表**，按提示用触控 ID 或密码确认，并确保开关已打开：

<p align="center">
  <img src="assets/screenshots/zh/permission-guide.png" alt="拖拽授权小窗：把 VoiceX 图标拖到辅助功能列表中" width="420" />
</p>

授权完成后小窗自动关闭，VoiceX 回到前台，快捷键立即可用，无需重启。

- 如果 VoiceX 已在列表中，打开它的开关即可。
- 如果开关已打开但不起作用（例如重新安装后），用列表下方的「−」移除 VoiceX，再重新拖入。
- 极少数情况下卡片会提示「重启以完成设置」，点击「重启 VoiceX」即可。

Windows 不需要额外授权。只有当系统关闭了麦克风权限时才会出现提示卡片，点击「打开设置」，在 **设置 → 隐私和安全性 → 麦克风** 中打开「麦克风访问权限」和「允许桌面应用访问你的麦克风」。

授权完成后，可以在 **通用** 页查看系统权限，也可以开启「登录时自动启动」。

在 **通用 → 悬浮窗** 中，可以切换「经典」和「增强」样式，也可以开启半透明。点击「预览」即可查看听写和朗读的效果，预览期间不会录音或输入文字。

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="assets/screenshots/zh/general-settings-dark.png" />
    <img src="assets/screenshots/zh/general-settings.png" alt="VoiceX 通用设置中的启动选项、悬浮窗样式与系统权限" width="900" />
  </picture>
</p>

### 2. 选择语音识别引擎

在 **模型与服务 → 云服务** 点击「添加连接」，或在 **本地模型** 下载离线模型。然后到 **语音识别** 选择[识别引擎](#语音识别引擎)。云服务列表会显示连接支持的功能。点击「当前用途」中的功能名可直接前往设置。未使用的连接可点「设置用途」，到功能页确认后才会切换。

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="assets/screenshots/zh/cloud-services-dark.png" />
    <img src="assets/screenshots/zh/cloud-services.png" alt="模型与服务的云服务列表，显示添加连接按钮、各连接支持的功能和当前用途" width="900" />
  </picture>
</p>

需要润色或翻译时，在 **模型与服务 → 默认语言模型** 选择模型，再到 **润色与翻译** 开启对应功能。

### 3. 开始听写

在 **输入 → 热键** 查看或修改录音热键（图中为 **F8**）。把光标放在任意输入框，轻点一次开始说话，再按一次结束。

在 Mac 上，如果键盘顶排默认控制亮度、播放等功能，请按 **Fn + F8**。如果默认使用标准 F 键，直接按 **F8** 即可。VoiceX 将这两种按法都识别为 **F8**。这条规则适用于 F1–F12 和以前录制的热键，其他修饰键会保留。

## 交互模式

一个热键对应三种操作：

| 手势 | 模式 | 行为 |
|---|---|---|
| **轻点**（按下即松） | 免提听写 | 持续录音直到再次轻点热键或达到最长时长，无需一直按住。 |
| **长按**（按住不放） | 按住说话 | 按住期间录音，松开即结束。 |
| **双击** | 翻译 | 与免提听写相同，但结果由大模型翻译为英文（需配置 LLM）。 |

长按阈值和双击间隔均可调。录音期间按 **Escape** 可随时取消并丢弃。

使用增强样式时，翻译听写会显示金色波形，方便你在说话时确认当前模式。

<p align="center">
  <img src="assets/screenshots/zh/hud-translate.png" alt="翻译听写时的金色波形" width="203" />
</p>

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="assets/screenshots/zh/input-settings-dark.png" />
    <img src="assets/screenshots/zh/input-settings.png" alt="VoiceX 输入设置：热键、交互时序和麦克风" width="900" />
  </picture>
</p>

在「输入 → 录音」中开启 **录音时静音**（默认关闭）后，录音期间会把系统默认输出静音，结束后恢复。只切换静音开关、不改音量，播放器继续播放，音乐不会被录进去。本来就静音的设备不受影响；无法软件静音的设备（如 macOS 上的 HDMI 输出）会在设置页提示。

在 **输入 → 录音** 选择常用麦克风。如果录音开始时该设备已断开，VoiceX 会临时使用系统默认麦克风。设备重新连接后，下次录音会自动切回。

## 普通朗读、翻译朗读和概要朗读

在**任意应用**里选中一段文字，按热键即可朗读：

| 热键（可改） | 作用 |
|---|---|
| **⌥⌘R** 朗读（Windows：Ctrl + Alt + Win + R） | 读出选中的文字 |
| **⌥⌘T** 翻译朗读（Windows：Ctrl + Alt + Win + T） | 先由大模型翻译成目标语言（默认英文）再朗读；已经是目标语言的文本只做整理、不翻译 |
| **概要朗读**（默认关闭，未绑定热键） | 在「朗读」中开启后，从托盘点「朗读概要」或录制自己的热键。按所选语言和详略程度生成讲稿并朗读 |

三种模式都先取选中文字。没有选中或应用不支持取词时，按「没选中文字时读剪贴板」的设置使用当前剪贴板文字，HUD 会在播放前注明来源。按任一朗读热键、**Escape** 或托盘中的「停止朗读」可以停止生成或播放。

**概要语言**默认跟随界面语言，与翻译朗读独立。也可以选择「跟随原文」或指定语言。只有「跟随原文」会直接朗读简短清晰的文字。其他情况下，模型直接用目标语言生成讲稿，简短消息尽量保留完整信息。

**概要朗读**默认使用「标准」，保留结论、依据和重要例外。还可选「简短」或「详细」。若模型明确提示容量不足，长文可能分段提取要点，再合并成一份讲稿。生成失败时停止。模型可能遗漏或误读细节，关键数字请核对原文。

概要、翻译和整理的提示词默认收起。展开「概要提示词」可编辑模板，预览包含概要语言要求的实际提示词或恢复默认。`{{DETAIL}}` 会替换为当前档位的要求，删除后可自行规定篇幅。超长文本分段时，模板用于最终讲稿。概要模板只保存在本机。

在 **朗读 → 概要朗读** 中可以单独指定模型。下图中，概要朗读使用 Gemini，其他功能仍使用默认语言模型。

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="assets/screenshots/zh/summary-reading-settings-dark.png" />
    <img src="assets/screenshots/zh/summary-reading-settings.png" alt="概要朗读跟随界面语言，使用标准详略程度和单独设置的 Gemini 模型" width="900" />
  </picture>
</p>

在 **朗读 → 声音** 中选择引擎和音色，开启「朗读字幕」。支持进度回报的引擎可以逐句显示大字幕。关闭字幕或使用 macOS 系统默认声音时，悬浮窗会切换为紧凑的朗读指示器。

<p align="center">
  <img src="assets/screenshots/zh/reading-caption.png" alt="朗读中的当前句字幕" width="635" />
  <img src="assets/screenshots/hud-speaking.png" alt="紧凑朗读悬浮窗" width="182" />
</p>

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="assets/screenshots/zh/reading-settings-dark.png" />
    <img src="assets/screenshots/zh/reading-settings.png" alt="声音页按语言匹配音色，同一个团子音色读中文用 1.30×，读英语用 1.00×" width="900" />
  </picture>
</p>

在 **朗读 → 声音** 中，可以固定使用一个音色，也可以按朗读语言自动匹配。普通朗读保留原文语言。翻译和概要默认跟随声音设置，也可以在各自的页签里为目标语言指定音色。每个模型单独保存这些选择。

每个模型都有默认语速。点音色旁的倍速，可以为这个音色单独调速并试听。多语言音色还能按语言设置，例如同一个音色读中文用 1.30×，读英语用 1.00×。翻译和概要按实际朗读的语言选用语速。蓝色倍速表示已单独调整，可在「声音」页展开「已单独调整」查看或移除。

音量仍按引擎记忆。若旧连接保存了不同语速，尚未单独调整的模型会沿用旧值。可以选择「统一旧版语速」，之后也能恢复。

在 **朗读 → 普通朗读** 设置快捷键、原文上限和朗读前整理。整理只用于普通朗读，关闭后仍保留模型和提示词。点「声音设置」可以调整共用声音，再返回当前页签。

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="assets/screenshots/zh/plain-reading-settings-dark.png" />
    <img src="assets/screenshots/zh/plain-reading-settings.png" alt="普通朗读的声音摘要、快捷键、原文上限与可选的朗读前整理" width="900" />
  </picture>
</p>

在 **朗读 → 翻译朗读** 选择目标语言和译文音色，设置是否复制译文、保存历史。翻译朗读、概要朗读和朗读前整理都可以跟随默认语言模型，也可以各自单独设置。

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="assets/screenshots/zh/translate-reading-settings-dark.png" />
    <img src="assets/screenshots/zh/translate-reading-settings.png" alt="翻译朗读的目标语言、译文音色、历史记录和跟随默认的翻译模型" width="900" />
  </picture>
</p>

| | 说明 |
|---|---|
| **读什么** | 优先直接读取选中的文字。启用「取词兼容模式」后，必要时会模拟复制并恢复剪贴板。密码框和密码管理器隐藏的内容不会被读 |
| **字幕** | 默认开启，在 Dock 或任务栏上方显示当前朗读的内容，最多两行。空间不足时自动缩小字号。macOS 系统默认声音只显示朗读图标，选定具体音色后可显示逐句字幕 |
| **翻译朗读** | 可按目标语言指定译文音色。翻译失败时在 HUD 上报错，**不会退回去朗读原文**。原文和译文默认保存在本机历史（不保存音频，不参与同步），也可以把译文复制到剪贴板 |
| **长度上限** | 在各朗读页签中分别设置原文上限，可选不限或 4K–128K 字符（按字符计，空格和换行也算；1K = 1000 字符）。普通朗读默认不限，翻译朗读默认 16K，概要朗读默认 32K。超过上限时 HUD 会提示，不会截断后朗读；「朗读前整理」使用普通朗读的上限 |
| **朗读前整理**（可选） | 先让大模型去掉 Markdown、HTML 标记和链接，只读正文；网页上复制的表格会读成完整句子。整理失败时照读原文 |
| **与听写互斥** | 开始听写时朗读自动停止，避免朗读声被麦克风录进去 |

**朗读引擎：**

- **系统语音**（仅 macOS）：离线、免配置，默认使用「系统设置 → 辅助功能 → 朗读内容」中的声音。
- **NeuTTS Mini 1（本地）** 支持 Apple Silicon Mac 和具备 AVX2、FMA、F16C 的 Windows x64 电脑。在「模型与服务 → 本地模型」按需下载推理插件、基础模型和语言包，回到「朗读」选择主声线即可离线使用。共 9 种语言、22 个音色，覆盖中、英、日、韩、德、法、西、葡、意。中文、日语和韩语可为文中的英文另选声线。日语还需下载 Open JTalk 词典。
- **Qwen3-TTS（本地 MLX）** 适用于 macOS 15 及以上的 Apple Silicon Mac。首次使用时，在「模型与服务 → 本地模型」选择 Qwen3-TTS，点「下载所需文件」。下载完成后，回到「朗读」选择 Qwen3-TTS 和已安装的型号。两档共用[推理引擎和内置音色](https://github.com/xuyungit/VoiceX/releases/tag/mlx-tts-runtime-0.2.4-local.language)及语音解码器，模型权重按需从 Hugging Face 下载。首次下载约 2.54 GB 或 4.57 GB。文件就绪后可离线合成语音。
  - 提供 [9 个音色](assets/config/reading/qwen_mlx_voices.json)，包括普通话、北京话、四川话、英语、日语和韩语音色。朗读语言可自动识别或单独指定。默认用「技术说明」和 1.2 倍速。两档均可切换「自然朗读」，调速范围为 0.8～1.5 倍。1.7B 还可选「自定义」并输入朗读指令。
  - 在「本地模型」也可单独下载或删除各档模型。若要保留另一档，请保留共享的推理引擎和语音解码器。
- **Microsoft Edge 在线朗读**：无需账号和密钥，Windows 上的默认引擎。
- **AssemblyAI TTS 1.1** 可与语音识别共用「模型与服务」中的连接。内置 46 个音色，默认选用普通话 Hongbin。朗读语言默认跟随音色，也可单独指定。播放音量可调，语速在本机调整，支持 0.5–2 倍速，导出 MP3 时同样生效。开启字幕后，按[词级时间戳](https://www.assemblyai.com/docs/tts/word-boundaries)显示当前句，长句按短语分段显示。没有可用时间戳时显示当前合成段。
- **Deepgram** 在「朗读」中可复用 Deepgram 识别连接，也可单独绑定。两个模型分别保存朗读和翻译朗读音色。试听使用所选音色的语言，字幕显示当前合成段。可调播放音量，播放和 MP3 导出均支持 0.5–2 倍速。VoiceX 请求 Deepgram [不保留合成文本和音频](https://developers.deepgram.com/trust-security/your-data)。
  - **[Aura-2](https://developers.deepgram.com/docs/tts-models)** 是默认模型，提供 [92 个音色](assets/config/reading/deepgram.json)，默认选用美式英语 Thalia。支持英语、西班牙语、德语、法语、意大利语、荷兰语和日语。语速由本机调整。
  - **[Flux TTS](https://developers.deepgram.com/docs/flux-tts/voices)** 提供 [356 个音色](assets/config/reading/deepgram_flux.json)。首次切换时使用普通话 Haoran，也可选台湾普通话 Yawen、粤语 Manlok 等。中文处于早期试用阶段，建议将数字、日期和缩写写成希望听到的读法。优先使用服务端调速，超出范围或步长的部分由本机调整。
- **OpenAI** 使用 [Realtime API](https://developers.openai.com/api/docs/guides/text-to-speech) 生成 AI 合成语音。在「朗读」选择已有的 OpenAI 官方连接，或在「模型与服务」中添加连接。朗读、语音识别和大模型可以共用连接，也可分别绑定。默认使用 `gpt-realtime-2.1-mini` 和 `marin`，可切换到 `gpt-realtime-2.1`。支持 10 个音色、朗读风格、音量和本机 0.5–2 倍速。字幕显示当前播放的合成段。
- **Google Gemini** 支持 [Gemini 3.8 Flash-Lite TTS 和 Flash TTS](https://aistudio.google.com/docs/speech-generation)，默认使用 Flash-Lite 和 Kore 音色。两款模型共用 30 个预置音色，可在「朗读风格」填写「语气平静，稍慢」等指令。朗读与语音识别可以共用「模型与服务」中的同一个 Gemini 连接，也可以分别选择不同的连接。只有共用连接时，修改或清除该连接的 API Key 才会同时影响两者。
- **火山引擎豆包 Seed-TTS**（默认 3.0，可选 2.0。API Key 所在项目需开通所选模型，两代分别保存音色）、**阿里云百炼**（Qwen-Audio 4、3.1、3.0，Qwen3-TTS 方言音色、CosyVoice）、**小米 MiMo**、**DeepSeek**、**Microsoft Azure Speech**。

**本机变速。** Gemini、MiMo、DeepSeek 和 NeuTTS 支持 0.80–1.50 倍速，每次调整 0.05 倍。1.00 倍原样播放，其他倍率在本机变速并保留音调。试听和实际朗读使用同一套调速方式。Gemini 和 MiMo 的 MP3 导出保持原速，不接受 `--speed`。

**字幕跟随播放进度。** Edge、Azure Speech、AssemblyAI、豆包 Seed-TTS 2.0 / 3.0、百炼 Qwen-Audio 3.0 / 3.1 / 4 和 CosyVoice v3 / v3.5 支持按时间戳显示当前句。macOS 选定具体音色后，字幕跟随系统回报的朗读位置。长句优先按短语切换。语种、音色或引擎不提供时间信息时，字幕显示当前合成段。

云端引擎均为流式合成，开始出声的时间因服务和网络而异，长文本分段合成。音色和支持的参数按引擎保存，可先试听；部分阿里云模型还支持用一句话描述朗读风格。

Edge 无需密钥。保存朗读密钥后，可按区域查询 Azure 音色，或查询百炼 Qwen-Audio 和 CosyVoice 当前模型可用的复刻、设计音色。使用 Azure 或支持自定义音色的百炼模型时，可在常用音色或译文音色列表末尾选择「自定义音色」，再输入音色 ID。

这三家服务的音色列表在本地缓存 24 小时，切换引擎或重启后仍可复用。过期后再次打开时可先选用已有音色，列表会在后台更新。点刷新可立即重新查询。查询不会发送朗读文本。

DeepSeek 语音识别和朗读与 DeepSeek 大模型共用 API Key。

**Windows：** 没有系统语音，默认使用 Edge 在线朗读。以管理员身份运行的应用读不到选中文字，除非 VoiceX 也以管理员身份运行。

### 与 macOS 自带「朗读所选内容」的差异

macOS 自带同类功能（系统设置 → 辅助功能 → 朗读内容，默认 Option + Esc），两者可以共存，默认热键互不冲突。VoiceX 的不同在于：

- **可以使用云端音质**。系统功能只能用本机音色，第三方应用可用的中文本机音色都是精简档；系统功能默认听起来更好，是因为它使用了不对第三方开放的 Siri 音色。
- **参数按引擎独立保存**，可以试听后再决定。
- **与听写共用一套热键**，冲突会在设置页直接标出。

系统功能也有 VoiceX 不做的：逐词高亮，以及在登录界面等位置工作。

### 命令行导出 MP3

`voicex-tts` 可以把文本或 Markdown 文件合成为 MP3，复用桌面端保存的朗读引擎、音色和大模型设置。桌面安装包和更新包不包含这个命令行工具。需要时可在仓库根目录单独编译，或直接从源码运行。

```bash
# 单独编译到 target/release/voicex-tts（Windows 为 voicex-tts.exe）
cargo build --locked --release -p voicex-gpui --bin voicex-tts

# 直接使用 Edge 在线语音，不经过大模型
cargo run -p voicex-gpui --bin voicex-tts -- notes.md --tts edge --no-llm

# 用 AssemblyAI 的 Hongbin 音色以 1.25 倍速导出原文
cargo run -p voicex-gpui --bin voicex-tts -- notes.md --tts assemblyai --voice aai-hongbin --speed 1.25 --no-llm -o notes.assemblyai.mp3

# 使用 Deepgram 的美式英语音色 Thalia 导出英文原文
cargo run -p voicex-gpui --bin voicex-tts -- notes.md --tts deepgram --voice aura-2-thalia-en --no-llm -o notes.deepgram.mp3

# 用 Deepgram Flux 的普通话音色 Haoran 导出中文原文
cargo run -p voicex-gpui --bin voicex-tts -- notes.md --tts deepgram --tts-model flux --voice flux-haoran-zh --no-llm -o notes.flux.mp3

# 使用已在「朗读」中绑定的 OpenAI 连接，以 1.25 倍速导出原文
cargo run -p voicex-gpui --bin voicex-tts -- notes.md --tts openai --tts-model gpt-realtime-2.1-mini --voice marin --speed 1.25 --no-llm -o notes.openai.mp3

# 使用 Gemini Flash 朗读原文。切换到 Flash-Lite 时使用 gemini-3.8-flash-lite-tts
cargo run -p voicex-gpui --bin voicex-tts -- notes.md --tts gemini --tts-model gemini-3.8-flash-tts --voice Kore --no-llm -o notes.gemini.mp3

# 使用已配置的朗读大模型翻译成英文，并保留处理后的文本
cargo run -p voicex-gpui --bin voicex-tts -- notes.md --translate --to en --save-text notes.en.txt -o notes.en.mp3
```

导出按桌面端的规则选择音色和语速。普通导出按原文语言选择，翻译导出按目标语言选择，优先使用该语言的译文音色。用 `--voice` 或 `--speed` 可以临时覆盖对应设置。Gemini 和 MiMo 的变速只在播放时生效，导出 MP3 时不支持 `--speed`。

默认输出为输入文件名加 `.mp3`（如 `notes.md.mp3`），完整选项见 `--help`。桌面端选择系统语音时，导出改用 Edge；DeepSeek、NeuTTS 和本地 Qwen3-TTS 暂不支持 MP3 导出，请使用 `--tts` 选择其他引擎。合成全部成功后才替换目标文件，失败时保留原文件。

### 数据去向

- macOS 默认的**系统语音**在本机合成。Windows 默认的 Edge 在线朗读会把文字发给微软在线服务。
- 选择云端引擎后，**要读的文字会发送给该服务商**合成；设置页会明确提示。
- 翻译、概要和朗读前整理会把选区或当前剪贴板文字发给朗读大模型。使用云端语音时，语音服务收到生成的讲稿，短文直读时收到原文。短文直读跳过大模型。
- 普通朗读和概要朗读**不保存**文本和音频；翻译朗读默认把原文和译文保存在本机历史（可关闭），不会上传同步服务器。日志只记录长度、目标应用和错误码，不记录文本内容。

## 语音识别引擎

在 **语音识别** 页切换引擎、选择模型并调整参数，参数说明可通过旁边的帮助图标查看。

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="assets/screenshots/zh/asr-settings-dark.png" />
    <img src="assets/screenshots/zh/asr-settings.png" alt="语音识别页中的 Soniox 实时模型、热词开关、语言提示和测试识别按钮" width="900" />
  </picture>
</p>

| 引擎 | 方式 | 说明 |
|---|---|---|
| 火山引擎（豆包语音） | 云端实时（默认） / 实时双遍 / 录完识别 | 中文优化；支持热词、数字规整、标点 |
| Google Cloud Speech-to-Text V2 | 云端实时 | 使用 `chirp_3`；多语种，支持短语增强 |
| Fun-ASR Realtime | 云端实时 | 阿里云百炼；低延迟；部分模型可使用词典作为上下文 |
| 通义千问（百炼 ASR） | 云端实时流式（默认） / 实时识别 + 录后精修 / 录完识别 | Qwen Audio 需要百炼业务空间 ID 或完整的业务空间端点，支持热词权重和实时上下文。录后整段精修默认关闭；录完识别和启用录后精修时单次最长 5 分钟 |
| AssemblyAI | 云端实时 | Dictation 松键后返回整段终稿，最长 20 分钟。[实时预览](https://www.assemblyai.com/docs/dictation/live-preview)额外计费，默认关闭。也可选 STT 3.7 的两个实时模型 |
| Google Gemini | 云端实时 / 录完识别（默认） | 两个专用实时转写模型单次最长 10 分钟。`gemini-3.8-live` 和 `gemini-4-live` 可能在录音结束后才出字，也可能产生语音输出费用。4 Live 实测可能漏掉句尾 |
| Cohere | 录完识别 | 14 种语言可选，Transcribe 2 / Nano 支持自动检测 |
| [Deepgram](https://developers.deepgram.com/reference/speech-to-text/listen-streaming) | 云端实时 | 默认识别中文。Nova-3 选「多语混说」后，可勾选[语言提示](https://developers.deepgram.com/docs/nova-3-language-prompting)，不选则自动识别。Nova-2 多语混说仅支持英语和西班牙语。VoiceX 请求[不保留音频和转写内容](https://developers.deepgram.com/trust-security/your-data) |
| Soniox | 云端实时 | 实时听写和历史重新转录均使用 Ogg Opus 上传，支持热词。可勾选[语言提示](https://docs.soniox.com/stt/concepts/language-hints)，不选则自动识别。保留已有的 V4、V5 配置 |
| StepAudio（阶跃星辰） | 录完识别 | 单次录音最长 30 分钟 |
| 小米 MiMo | 录完识别 | 默认自动检测语言，可指定中文或英文 |
| DeepSeek | 录完识别 | 自动检测语言；单次最长 120 秒、8 MiB，不支持热词 |
| [百度语音识别](https://cloud.baidu.com/doc/SPEECH/s/rmwdj6ina) | 云端实时 | `qianfan-asr-v1` 边录音边出字；需百度智能云 API Key，并开通实时语音识别大模型邀测权限 |
| [腾讯云语音识别](https://cloud.tencent.com/document/product/1093/135476) | 云端实时 | 需开通腾讯云语音识别并填写 App ID、Secret ID 和 Secret Key。默认混元 ASR 3.0 正式版（`Hy-ASR`，单次最长 5 分钟）。升级时自动迁移混元预览版，保留已选的中英大模型 2.0（`16k_zh_en_2.0`）。可用「测试识别」验证选中的模型 |
| OpenAI | 云端实时 / 录完识别（默认） | `gpt-live-transcribe` 边录音边出字；`gpt-transcribe` 在音频提交后出字。两者支持关键词和多语种提示，旧模型通过提示词接收词典 |
| ElevenLabs | 云端实时（默认） / 录完识别 | 可在录音结束后整段精修；词典只在录完识别时传入 |
| [Coli](https://www.npmjs.com/package/@marswave/coli) | 本地离线，实时（默认） / 录完识别 | 基于 SenseVoice / Whisper，需单独安装 |
| Qwen3-ASR（MLX 本地流式） | 本地离线，实时出字 | 仅 Apple Silicon Mac，macOS 15 及以上。0.6B 4-bit，模型和引擎按需下载。 |
| [TinyASR（本地流式）](https://github.com/dkaraush/tinyasr) | 本地离线，实时识别 | 按语言下载模型，支持普通话、粤语、英语、德语、法语等 |
| [X-ASR（本地流式）](https://k2-fsa.github.io/sherpa/onnx/x-asr/index.html) | 本地离线，实时识别 | Windows x64 和 Apple Silicon Mac，支持中英双语和标点，模型和引擎按需下载 |
| 本地模型（transcribe.cpp） | 本地离线，录完识别 | Windows 和 Intel Mac 使用 CPU，Apple Silicon Mac 使用 Metal，内置 Silero VAD，完全离线；见下文 |
| Qwen3-ASR（本地） | 本地离线，录完识别 | 仅 Apple Silicon Mac，阿里开源模型，完全离线；见下文 |

### 内置 ASR 模型预设

下表按识别模式列出 [VoiceX 模型目录](assets/config/asr/models.json) 中的可选预设。

| 引擎 | 识别模式 | 默认模型 | 其他可选模型 |
|---|---|---|---|
| 通义千问 | 实时 | `qwen-audio-3.1-asr-flash-message` | `qwen-audio-4-asr-streaming`、`qwen-audio-3.1-asr-flash-streaming`、`qwen-audio-3.0-asr-flash-streaming`、`qwen3-asr-flash-realtime` |
| 通义千问 | 录完识别 | `qwen-audio-3.1-asr-flash` | `qwen-audio-4-asr`、`qwen3-asr-flash`、`qwen-audio-3.0-asr-flash` |
| Fun-ASR | 实时 | `fun-asr-realtime` | `fun-asr-realtime-2026-02-28`、`fun-asr-flash-8k-realtime`、`fun-asr-flash-8k-realtime-2026-01-28` |
| AssemblyAI | 实时 | Dictation | STT 3.7 Realtime、STT 3.7 Realtime Agent |
| Google Gemini | 实时 | `gemini-transcribe-live-1` | `gemini-3.5-transcribe-live`、`gemini-3.8-live`、`gemini-4-live`（实验候选） |
| Google Gemini | 录完识别 | `gemini-3.5-flash-lite` | `gemini-transcribe-1`、`gemini-3.1-flash-lite`、`gemini-3.5-transcribe` |
| Cohere | 录完识别 | `cohere-transcribe-03-2026` | `cohere-transcribe-2.0`、`cohere-transcribe-2.0-nano`、`cohere-transcribe-arabic-07-2026` |
| Deepgram | 实时 | `nova-3` | `nova-2` |
| Soniox | 实时 | `stt-rt-v6` | |
| StepAudio | 录完识别 | `stepaudio-3-asr-max` | `stepaudio-2.5-asr` |
| 小米 MiMo | 录完识别 | `mimo-v2.5-asr` | |
| 百度语音识别 | 实时 | `qianfan-asr-v1` | |
| 腾讯云语音识别 | 实时 | `Hy-ASR` | `16k_zh_en_2.0` |
| OpenAI | 实时 | `gpt-live-transcribe` | `gpt-transcribe`、`gpt-4o-transcribe`、`gpt-4o-mini-transcribe`、`whisper-1` |
| OpenAI | 录完识别 | `gpt-transcribe` | `gpt-4o-transcribe`、`gpt-4o-mini-transcribe`、`whisper-1` |
| ElevenLabs | 实时 | `scribe_v3_live` | `scribe_v2_realtime` |
| ElevenLabs | 录完识别 | `scribe_v3` | `scribe_v2` |

目前推荐豆包、通义千问、ElevenLabs、Soniox 和 Coli，但体验因人而异，发音习惯、用词和使用领域都会影响效果。

- 云端引擎需要对应平台的凭据。实时识别会使用系统代理设置。
- 服务商下线的模型会从预设中移除：已保存的配置会自动迁移到同一服务商的对应模型；无法安全迁移的会保留并在设置页提示手动选择。
- **AssemblyAI** 在「模型与服务」中选择美国（US，默认）或欧洲（EU）地域。识别和 TTS 1.1 可共用一个连接，也可分别选择。首次使用默认选 Dictation。需要边说边出字时，可开启 Dictation 实时预览，或选择 `assemblyai-stt-3-7-realtime` 或 `assemblyai-stt-3-7-realtime-agent`。三款识别模型都支持语言提示（如 `zh,en`）和热词。
- **Deepgram** 开启词典后，实时听写和历史重转会向服务发送热词。「测试识别」不发送词典。[Nova-3](https://developers.deepgram.com/docs/keyterm) 每行保留一个完整词条或短语，[额外计费](https://deepgram.com/pricing)。服务端上限为 500 token。VoiceX 从前 100 条去重词条中按顺序选取，按 UTF-8 共计 500 字节、每条另计 1 字节来估算，跳过放不下的词条。[Nova-2](https://developers.deepgram.com/docs/keywords) 按空白拆词后去重，跳过含英文冒号的词，最多发送 100 个词、共 2,000 字节。建议把重要词条放在前面。
- Coli 可在「模型与服务 → 本地模型」中指定 SenseVoice 模型目录或 ONNX 文件的绝对路径，旁边需有配套的 `tokens.txt`；留空仍使用 coli 默认模型。自定义模型和指定语言需要 coli **0.0.20 或更新版本**，适用于实时识别、Batch 和 SenseVoice 录后精修，不影响 Whisper。`2025-09-09` 版侧重粤语且不支持标点，需自行下载后指定路径。

### 本地离线识别（Windows 与 macOS）

TinyASR、X-ASR 和 Qwen3-ASR（MLX）边说边出字。transcribe.cpp 和原有的 Qwen3-ASR（本地）在松开热键后整段识别。这些方式都在本机处理音频。

#### 1. 本地模型（transcribe.cpp，支持 Windows 与 macOS）

跨平台离线识别方案，支持 **Windows x64 和 Intel Mac（CPU）** 与 **Apple Silicon Mac（Metal 加速）**。VoiceX 安装包自带 `transcribe.cpp` 动态库与 Silero VAD 语音检测模型（Windows 安装包同时随附所需 VC++ 运行库），无需额外配置路径、命令行工具或显卡驱动。

在 **模型与服务 → 本地模型** 选择 **ASR · 本地模型（transcribe.cpp）**，再选择模型和下载源。下载完成后，点击「前往语音识别」选择已安装的模型。下载本身不会切换服务。

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="assets/screenshots/zh/local-models-dark.png" />
    <img src="assets/screenshots/zh/local-models.png" alt="本地模型页中 transcribe.cpp 的安装状态、下载源和前往语音识别按钮" width="900" />
  </picture>
</p>

- **Qwen3-ASR 0.6B（Q4_K_M，推荐）**：约 590 MB，体积更小、速度更快；**Qwen3-ASR 0.6B（Q8_0）**：约 850 MB，量化精度更高。
- **HF Mirror（国内镜像）和 Hugging Face** 提供完全相同的 GGUF 文件并校验 SHA-256；支持暂停、重启后续传以及暂停后切源续传。
- 录音开始时自动在后台预热运行时和模型，默认空闲 5 分钟后释放模型，可调整时长或选择常驻内存。内置 Silero VAD 裁剪静音并支持长语音分段转写。
- 支持强制语种（默认中文，可选英文或自动检测）与词典提示（默认开启）。
- 模型独立存放，不影响旧版 `Qwen3-ASR（本地）` 模型；引擎随 VoiceX 更新，已下载的模型会保留。

#### 2. Qwen3-ASR（本地，仅 Apple Silicon Mac）

仅支持 **Apple Silicon Mac**。VoiceX 安装包自带 `qwen-asr` 引擎，无需安装 Rust 或命令行工具，也不使用系统中已有的引擎。Windows 和 Intel Mac 暂不支持。

在 **模型与服务 → 本地模型 → Qwen3-ASR（本地）** 中选择模型和下载源，下载完成后回到 **语音识别** 选择使用：

- **0.6B（推荐）**：下载约 1.88 GB；**1.7B**：下载约 4.70 GB。首次识别还会生成缓存，界面显示模型、缓存及未完成下载的总占用。
- **ModelScope（魔搭）和 Hugging Face** 提供相同模型。支持暂停、退出应用后续传，以及暂停后切换下载源续传；完整文件会校验 SHA-256。
- 在“更多”中可重新下载、清理未完成下载或删除模型。删除同时清理其缓存；重新下载完成前保留现有可用模型。
- 引擎随 VoiceX 更新。已下载的模型保存在[本地模型目录](docs/model-services.md#本地模型目录)，更新应用时保留，不单独检查模型升级。

以前自行配置的模型目录不会自动导入，请在设置页下载所需模型。

强制语种默认中文，建议保持；自动检测可能在句子中途切换为英文。词典默认开启，通过提示词传给模型，只使用前 60 条。松开热键后整段出字，口述数字不会自动转成阿拉伯数字。

#### 3. X-ASR（本地流式，支持 Windows x64 与 Apple Silicon Mac）

在 **模型与服务 → 本地模型 → X-ASR（本地流式）** 点击「下载模型」。VoiceX 从 GitHub 下载 160 ms 分块的中英双语 INT8 标点模型和 sherpa-onnx 引擎，共约 142–143 MB。安装完成后回到「语音识别」选择 X-ASR，点击「测试识别」可离线识别内置样例。模型自动识别中英文，支持混说，分块长度由模型固定。日常听写时，HUD 实时出字，停录后由同一个模型定稿。

首次加载模型时即可录音。听写、测试识别和历史转录共用一个 X-ASR 实例，重叠的请求会排队。X-ASR 最多可缓冲约 30 秒尚未处理的音频，正常识别时可以持续听写。缓冲满后仍有新音频进入，VoiceX 会停止录音并提示重试。录音保存成功后可在历史记录里重新转录。

下载中断后可选择「继续下载」。如果已经解压完成，VoiceX 会在本机重新校验文件并继续安装。若提示文件损坏，选择「重新下载」。

X-ASR 默认使用现有用户词典，在本机给热词加权。词条可以包含中文、英文字母和空格，含词表外字符、数字或特殊符号的词条会整条跳过，原词典保持不变。「测试识别」不带词典，可通过日常听写比较开关前后的效果。

「高级设置」中可调整词典增强强度（默认 2.5）、CPU 线程数（默认 1）和解码候选数（默认 4）。同音词误识别时可降低增强强度。修改词典或强度后，下次听写直接生效。修改线程数或候选数后，下次识别会重新加载模型。

「空闲后释放模型」默认 30 分钟，可改为 1 分钟、5 分钟、15 分钟、1 小时或常驻内存。首次识别时才加载模型，每次识别结束后重新计时。切换识别服务会释放模型内存。「更多 → 删除模型」会同时删除引擎。若启用了云端 AI 纠错或翻译，识别文本仍会进入相应的处理流程。

#### 4. Qwen3-ASR（MLX 本地流式）

仅支持 macOS 15 及以上的 Apple Silicon Mac。在 **模型与服务 → 本地模型 → Qwen3-ASR（MLX 本地流式）** 点击「下载模型和引擎」。VoiceX 从 GitHub 下载[运行包](https://github.com/xuyungit/VoiceX/releases/tag/mlx-asr-runtime-0.1.0)，从 Hugging Face 下载 [0.6B 4-bit 主模型](https://huggingface.co/mlx-community/Qwen3-ASR-0.6B-4bit)和 [DFlash 辅助模型](https://huggingface.co/wilsonzheng0327/Qwen3-ASR-0.6B-dflash)。共下载约 1.02 GB，安装后占约 1.16 GB。可暂停和继续下载。「更多 → 删除模型」会一并移除这套引擎和模型，其他本地模型不受影响。

适合以中文为主、夹杂英文的听写。灰字仍可修订，默认每 500 毫秒刷新。希望更快看到变化可选 200 毫秒，希望减少计算可选 1000 毫秒。长录音约每分钟优先在停顿处确认并转为黑字，停录时确认剩余文字。这些确认位置不会自动插入换行。

词典默认关闭。开启后，预览时会从前 30 个词条中按读音或拼写匹配。「高级设置」可调预览回退的 token 数，也可让定稿只使用本段预览匹配过的词。识别在本机完成。若启用了云端纠错或翻译，识别文本仍会进入相应的处理流程。

#### 5. TinyASR（本地流式）

进入 **模型与服务 → 本地模型 → TinyASR（本地流式）**，选择识别语言并下载。下载完成后在 **语音识别** 选择 TinyASR 和对应语言。每次录音使用一种语言。简体与繁体中文共用一个模型包，德语与法语也共用一个包。删除模型包会同时移除其中的所有语言。

TinyASR 在录音时更新预览并自动确认片段，松开热键后完成剩余识别。连续长时间说话可能显著增加内存占用。默认空闲 5 分钟后释放模型，可在设置中调整。

TinyASR 的「此服务使用热词 / 词典」默认关闭。开启后，实时听写和历史重转都会使用原生热词功能，增强强度为 1.3。模型按顺序检查用户词典去重后的前 64 条，仅增强能编码为 2 至 12 个词元的词条。设置页的测试识别不使用词典。

## 大模型（LLM）

在 **模型与服务 → 云服务** 添加连接。打开 **默认语言模型**，选择连接和模型，按需调整服务档位和推理强度。点击「刷新模型」可获取可用模型。

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="assets/screenshots/zh/llm-settings-dark.png" />
    <img src="assets/screenshots/zh/llm-settings.png" alt="默认语言模型的服务提供方、模型名称、服务档位、推理强度和各功能使用情况" width="900" />
  </picture>
</p>

「模型名称」支持直接输入模型 ID，也可以展开列表，输入关键词筛选后选择。

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="assets/screenshots/zh/model-choices-dark.png" />
    <img src="assets/screenshots/zh/model-choices.png" alt="可输入的模型名称和展开的模型列表" width="300" />
  </picture>
</p>

| 提供商 | 默认模型 |
|---|---|
| 火山引擎（豆包） | `doubao-seed-2-0-mini-260428` |
| OpenAI（或兼容接口） | `gpt-6-luna` |
| 通义千问（百炼） | `qwen4-35b-a3b` |
| DeepSeek | `deepseek-flash` |
| Google Gemini | `gemini-3.5-flash-lite` |
| Anthropic（Claude，也可填写兼容接口） | `claude-haiku-5-5` |
| 自定义 | 任何 OpenAI 或 Gemini 兼容接口 |

在「使用情况」中点击功能名，进入对应的 **润色与翻译** 或 **朗读** 设置。选择「单独设置」并保存后，该功能将使用自己的连接、模型和参数。选择「跟随默认」即可恢复。提示词由各个功能单独保存。

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="assets/screenshots/zh/polish-settings-dark.png" />
    <img src="assets/screenshots/zh/polish-settings.png" alt="润色与翻译页，听写润色和听写翻译各有模型选择和提示词" width="900" />
  </picture>
</p>

- **纠错** — 结合词典修正识别错误，提示词可自定义（`{{DICTIONARY}}` 占位符插入词典）。
- **翻译** — 双击热键时把结果翻译成英文。
- **测试模型** — 用当前提供商和模型发起一次真实纠错请求，查看耗时、实际发送的推理参数和效果。
- **最近输入上下文** — 可选把最近 5 条输入作为参考，优先使用修改后的版本。
- **推理强度默认最低** — 短文本纠错用不上「思考」，默认关闭以节省时间；测试结果会显示实际发送的参数。输出被截断时直接报错，不会使用半截结果。

## 词典与替换规则

在 **热词** 页输入专有名词，按回车添加。点击词条旁的 × 即可移除。

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="assets/screenshots/zh/dictionary-dark.png" />
    <img src="assets/screenshots/zh/dictionary.png" alt="热词页中的示例词条" width="684" />
  </picture>
</p>

- **词典** — 在「语音识别」页为当前引擎打开「此服务使用热词 / 词典」，即可把词典作为识别提示传给该引擎。开关按引擎分别保存。AssemblyAI、Deepgram、Google Gemini 和腾讯云语音识别默认关闭。AssemblyAI 最多支持 100 条热词，总计不超过 8,000 个字符。百度语音识别、Cohere、小米 MiMo、DeepSeek 和 Coli 的词典开关不可用。大模型纠错独立使用词典。
- **腾讯云热词** — 打开词典开关后，混元 ASR 3.0 和中英大模型 2.0 每次均可发送最多 128 个词条。每条最多 30 个字符，其中汉字最多 10 个，且不能含空白、英文逗号或竖线。
- **替换规则** — 精确、包含或正则匹配，在输入前替换识别结果；精确匹配忽略末尾标点。
- **文本格式** — 自动去掉短句末尾的标点（字数阈值可调），也可选删除多余空行。

## 文本输入

- 支持剪贴板粘贴（自动恢复原剪贴板）和模拟键入两种方式。
- 模拟键入时，如果最终文本含换行或制表符，VoiceX 会整段粘贴，无论是否启用大模型润色。
- 可按应用单独设置：普通输入框用粘贴，对粘贴敏感的编辑器改用键入。
- 文字会输入到开始输入时位于前台的应用，识别期间可以切换目标。

## 历史记录与统计

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="assets/screenshots/zh/history-dark.png" />
    <img src="assets/screenshots/zh/history.png" alt="VoiceX 历史页：按日期分组的示例听写记录" width="900" />
  </picture>
</p>

- 按日期分组浏览全部听写，点击行即可查看详情，也可回放录音、复制，并对比原始识别结果与大模型纠正结果。
- 搜索本机保存的全部历史，包括原文、输出文本和修改稿；空格分隔的关键词须全部命中，英文忽略大小写。可按听写、翻译听写、翻译朗读、识别失败或目标应用筛选，结果标亮命中内容并保留原有操作。
- 可直接编辑最终文本，修改后标记为「已修改」，复制时使用修改稿。如需跨设备同步修改稿，请在「同步」页开启「同时同步听写历史」和「同步修改稿」。
- 在「输入」中开启「记录输入后的修改」后，会短时观察你在支持的应用中对文字的后续修改，并在「历史 → 修改记录」中展示前后对比（默认关闭）。
- 可把某条记录翻译成英文并复制译文。
- 重新转录录音时，可为这一次选择识别服务和模型。普通听写可另选 AI 纠错模型，翻译听写可另选英文翻译模型。可以对比结果或将文字输入当前应用，日常听写设置保持不变。
- 识别失败的录音会保留下来，稍后可重新识别，不必重说。
- 文本和录音的保留期可选 7 / 30 / 180 / 365 天或永久。
- 在「概览」中选择「全部设备」，可以在累计数字下方对照本机用量。选择「仅本机」可单独查看当前设备。切换到「活动与应用」可查看近 52 周的听写热力图、应用分布和模型用量。

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="assets/screenshots/zh/overview-insights-dark.png" />
    <img src="assets/screenshots/zh/overview-insights.png" alt="VoiceX 概览活动与应用页：近 52 周听写热力图与目标应用分布（示例数据）" width="900" />
  </picture>
</p>

## 跨设备同步

在「设置 → 同步」中配对设备，可端到端加密同步统计、听写历史与修改稿。词典、替换规则、自定义提示词各有独立开关，每台设备默认关闭。首次开启会合并已有内容。同一原词的规则发生冲突时会暂停生效，两版都可在同步设置中查看和选择。录音和 API 密钥保存在本机。[自建服务器说明](./sync-server/README.md)

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="assets/screenshots/zh/sync-settings-dark.png" />
    <img src="assets/screenshots/zh/sync-settings.png" alt="同步设置示例，显示本机同步范围、同步状态和两台已关联设备" width="900" />
  </picture>
</p>

## 已知限制

- macOS 安装包按芯片架构分别提供，未经 Apple 公证。应用内更新会选择与当前应用架构一致的版本。
- 本地 Qwen3-ASR 暂不支持 Windows。

## 从源码构建

原生桌面版使用 Rust 和 GPUI。按[开发指南](./docs/development.md)准备环境后，在仓库根目录运行 `cargo xtask lab` 可隔离试用。运行 `cargo xtask dev` 会使用正式版的数据和同步设置。

## License

本项目基于 [MIT License](./LICENSE) 开源。第三方组件的许可信息见 [THIRD_PARTY_LICENSES](./THIRD_PARTY_LICENSES)。
