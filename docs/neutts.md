# NeuTTS Mini 1 本地朗读

首次使用时，在「模型与服务 → 本地模型」选择「NeuTTS Mini 1（本地）」，点「下载所需文件」安装默认声线所需的组件和语言包。下载不会改变当前朗读引擎。完成后回到「朗读」选择 NeuTTS 和已安装的声线。切换到其他声线时，点「管理文件」可下载缺少的语言包。

## 声线与文本

[清单](../assets/config/reading/neutts.json)统一定义 9 种语言的 22 个预设、资源版本、长度和 SHA-256。预设参考文本从已安装的 `voices.json` 读取。默认主声线为中文 Mei。仅中文、日语、韩语提供「英文使用独立声线」，初始开启，默认英文为 Amelia。关闭后用主声线读全文。其他引擎及其默认设置独立保留。

- 主声线确定正文语言。不会根据汉字猜中文或日文，也不会在德语中单独找英语。
- 开启独立英文声线时，识别英文单词、缩写、路径及连续短语，句内可多次切换。按字母和相邻字符分段，无法可靠区分只含 ASCII 字母的其他语言。保留原文与标点。中文双声线模式下，邻接汉字的孤立拉丁字母（如「情况A」「按 B 键」）由中文声线按字母名读出，沿用 NeuTTS 中文前端的字母读音，仅调整合成输入。字幕和历史仍显示原文。「Plan A」「AI」「Ctrl+C」「a.txt」仍使用英文声线。模型本身仍会处理数字和符号。
- 翻译朗读依照目标语言选预设，兼容的翻译音色优先。概要朗读依照输出语言选预设，选择原文语言时沿用主声线。可在「模型与服务 → 本地模型 → NeuTTS」预装所需文件。缺失文件或不支持目标语言时提示用户，避免自动转到在线服务。显式开启的大模型整理、翻译和概要仍按已有设置工作。
- [后端](../crates/voicex-desktop/src/tts/neutts/mod.rs)按估算长度分段，与其他引擎共用句末、分句和数字边界规则。单次合成若触及模型的 30 秒上限，会报告错误。播放按实际采样进度更新分段字幕，段内换声不重置字幕。没有逐字高亮。当前只支持朗读和试听，MP3 导出需另选支持的引擎。

## 按需安装

VoiceX 保留设置、下载器、资源清单和调用插件的代码。安装包不携带 NeuTTS 原生库、读音表、词表、声线、模型和词典。应用启动和安装包自检都不要求安装插件。首次安装默认的中文主声线和独立英文声线共需下载约 87.08 MB（Mac）或 87.78 MB（Windows）。

| 资源 | 下载量（十进制 MB） | 安装时机 |
| --- | ---: | --- |
| 平台插件，含词表、参考文本、许可和声明 | Mac 3.16，Windows 3.86 | 首次安装，只取当前平台 |
| Mini 1 主干和解码器 | 78.54 | 首次安装，所有语言共用 |
| 中文包，含中文读音表 | 5.21 | 选择中文时 |
| 其他语言的预设 | 每种 0.17–0.28 | 按语言下载，开启独立英文声线会包含英文包 |
| Open JTalk 词典 | 107.30 | 选择日语时，两条日语声线共用 |

文件放在[本地模型目录](model-services.md#本地模型目录)下的 `neutts/`。共享下载器支持断点续传、SHA-256 校验、临时文件、原子安装和占用保护。安装平台插件时只请求 [PyPI 2.0.1](https://pypi.org/project/neutts/2.0.1/#files) 对应发行文件中的指定字节范围。服务端需返回相符的 HTTP 206 和 Content-Range。下载块和解压后的文件分别校验，动态库每次重新加载前再次核验。Windows 仅从系统目录解析插件所需的系统 DLL。

Apple 芯片 Mac 与 Windows x64 使用 CPU 双线程，Windows 先检测 AVX2、FMA、F16C。不需要 Python、Core ML 模型或声音克隆编码器。调用时关闭模型用量报告。首次合成可能在权重旁生成 CPU 加速缓存，大小取决于硬件。推理会话空闲 60 秒后释放，磁盘缓存保留至删除基础模型。

在「模型与服务 → 本地模型 → NeuTTS」可单独删除语言包，也可点「卸载插件」并确认，移除引擎、模型、全部语言包、未完成的下载和缓存。删除时先释放推理会话。卸载保留声线偏好，已选用 NeuTTS 的用户再次朗读时需要重新安装或自行选择其他引擎。

## 维护资源清单

[macOS arm64](../assets/config/reading/neutts-macos-arm64.json) 和 [Windows x64](../assets/config/reading/neutts-windows-x64.json) 各自固定发行文件 URL 和各段校验值。升级时从 PyPI 核实完整 wheel 的 SHA-256，更新 `neutts.json` 中的版本和受影响包的 `revision`，再用[生成脚本](../tools/neutts_manifest.py)分别生成两个平台的清单。

```sh
uv run --no-project python tools/neutts_manifest.py macos-arm64 "$MAC_WHEEL" "$MAC_URL" "$MAC_SHA256"
uv run --no-project python tools/neutts_manifest.py windows-x64 "$WIN_WHEEL" "$WIN_URL" "$WIN_SHA256"
```

| 平台 | 2.0.1 发行文件 SHA-256 |
| --- | --- |
| macOS arm64 | `70d7bbab02e3ddc6d646acc1afeb31b5015ab15a8fbcc936f87f1574d814b8dc` |
| Windows x64 | `32365bbc0da068cff984c03591e3e5c38aeb89910306ea00002c4676917115b9` |

升级时同步核对 [C 接口](https://github.com/neuphonic/neutts/blob/508ae30ef672c0c523365d1671fbbd29851ada4d/runtime/include/neutts.h)、平台库导出符号、文本前端、预设参考文本及许可文件。

[官方模型页](https://huggingface.co/neuphonic/neutts-mini-1)要求同意条款并提供账户信息。清单使用固定版本的 Hugging Face 社区副本（JRufer 的权重、lunahr 的日语词典），预设来自 [Neuphonic 仓库](https://github.com/neuphonic/neutts/tree/508ae30ef672c0c523365d1671fbbd29851ada4d/neutts/voices)。可选 HF Mirror 仅替换 Hugging Face 下载域名。公开分发前应复核 [NeuTTS Open License 1.1](https://github.com/neuphonic/neutts/blob/508ae30ef672c0c523365d1671fbbd29851ada4d/LICENSE)、各预设的[来源及声明](https://github.com/neuphonic/neutts/blob/508ae30ef672c0c523365d1671fbbd29851ada4d/neutts/voices/VOICES.md)和下载渠道。插件保留上游声明原文，模型第三方说明中的版本标注仍为 1.0，所附 LICENSE 为 1.1。

## 回归验证

在仓库根目录执行 `cargo fmt --all -- --check`、`cargo xtask check` 和 `cargo xtask test`。以下额外检查使用临时数据，真实下载测试会下载全部语言。已有按清单 ID 分目录的原始文件时，设置 `VOICEX_NEUTTS_FIXTURE` 指向该目录即可离线复测。开启 `VOICEX_NEUTTS_PLAYBACK` 会以零音量使用默认输出设备，验证分段字幕、连续播放与取消。

```sh
cargo xtask release --build-only
target/release/VoiceX.app/Contents/MacOS/VoiceX --check-package
VOICEX_NEUTTS_PLAYBACK=1 cargo test -p voicex-desktop --lib real_neutts -- --ignored --nocapture
```

```powershell
cargo xtask release --build-only
& .\target\release\VoiceX\VoiceX.exe --check-package
$env:VOICEX_NEUTTS_PLAYBACK = '1'
cargo test -p voicex-desktop --lib real_neutts -- --ignored --nocapture
```

Windows 真机还需覆盖中文用户目录、日语混读、无网络重启、播放后立即删除、安装包覆盖升级以及不支持所需指令集的机器仍可使用其他引擎。
