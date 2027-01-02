# 模型与服务的迁移和恢复

## 配置归属

- 「模型与服务 → 云服务」保存连接名称、目标、授权及资源范围。相同供应商可以有多条连接。名称预填当前显示名，清空后恢复默认名称。官方服务隐藏固定地址，OpenAI 和百炼提供地域选择，已有自定义网关保留地址编辑。列表按服务商分组排列，跟随默认模型的任务合并显示。支持能力表示 VoiceX 已接入的服务。打开「管理连接」可查看所有关联用途并修改配置。点击列表中「管理连接」旁的箭头可为同一服务添加另一条连接。删除连接需再次确认，取消删除会保留编辑中的内容。更换授权影响所有引用者，改到其他服务地址需要重新填写对应凭据。新地址不兼容已绑定的服务时，请添加另一条连接。「保存」成功后异步验证当前连接，验证失败仍保留配置。凭据旁的链接跳转到相应服务的申请或帮助页面。
- 「模型与服务 → 本地模型」统一管理识别和朗读的模型文件。可下载、暂停、续传、重新下载、清理未完成下载或删除模型。下载不会切换当前服务。
- 语音识别、语言模型（默认和各任务）及朗读的供应商菜单只列出凭据齐全且支持当前用途的云连接。同一供应商的多条连接可分别选择。新增、修改、清空凭据或删除连接后，菜单随之更新，不会自动改用其他账号。上次联网验证结果不影响列表。
- 语音识别和朗读保留无需配置的服务（Edge 在线、macOS 系统语音）。本地引擎至少有一个完整可用的模型或音色才会列出。菜单末尾可添加连接、管理当前连接或打开「管理本地模型」。「管理文件」跳转到对应的本地模型。朗读模型可按所选型号或声线一次下载缺少的文件。文件就绪后，在对应功能页选择使用。选择云端文本任务时，即使使用本地音色，文本仍会交给选中的语言模型。
- 「模型与服务 → 默认语言模型」设置默认连接、模型和请求参数，点击「使用情况」中的功能可跳转到对应设置。「润色与翻译」和「朗读」分别管理听写和朗读的提示词与模型。听写润色、听写翻译、翻译朗读、概要朗读和朗读前整理各自跟随默认或单独指定连接、型号和参数。任务提示词与模型选择分开保存。更换默认模型不会改动单独指定的任务。

### 选择与返回

- 概览中的语音识别和 AI 纠错使用当前识别连接与听写润色任务的实际模型。云服务的「当前用途」与默认语言模型的五项「使用情况」可直接打开对应功能。关闭的任务仍计入跟随或独立数量。独立任务删除连接后保留失效绑定，需要明确重选或改回跟随。
- 未使用的连接可通过「设置用途」选择支持的功能。在功能页确认前继续使用原配置。独立任务还要保存模型参数。新增连接本身不启用功能。候选只保存连接 ID、修订和用途，连接变更后不能套用旧候选。手动切换侧栏结束返回路径。
- 「朗读 → 声音」控制共用引擎、主音色、风格、语速、音量、试听、字幕和剪贴板来源。普通朗读、翻译朗读和概要朗读分别管理开关、热键和原文上限。朗读前整理只影响普通朗读。译文音色按当前引擎及型号选择，不改变主音色。

### 朗读参数

[连接偏好](../crates/voicex-core/src/settings/services.rs)按引擎共享播放音量，按连接保留原有音色、音色语速与型号。多型号引擎按模型键保存跨连接共享的默认语速，未设置的型号沿用旧版引擎语速。只对明确列出的语速字段应用共享规则。旧连接存在不同语速时，先按原规则切换。确认统一后，将各连接旧值保留在本机私有偏好中，恢复时按连接 ID 写回。删除连接会清理对应备份。旧值一致时，首次修改语速清除重复副本，避免误报差异。

朗读按最终音色和输出语言取第一个已设置的倍速，依次为该音色在该语言的语速、音色通用语速、模型默认语速。全部保存为绝对倍速。移除选声映射保留该音色的语速。语言未知时跳过分语言语速，固定音色仅在设有语言例外且没有现成判断时做[本地语言识别](../crates/voicex-desktop/src/tts/language.rs)。每次朗读只确定一次语速。试听可使用未保存的草稿。

语速显示为实际倍率。Gemini、MiMo、DeepSeek、NeuTTS、Qwen3-TTS MLX 在本机调速，范围为 0.80–1.50×。Flux 在合成后由本机补足目标倍率。系统默认声音没有独立音量与音调，选择具体系统音色后才显示。不同执行路径共用一组控件，文本整理、翻译和概要仍由各任务选用的语言模型处理。

## 连接检查

- [验证请求](../crates/voicex-gpui/src/connection_check.rs)只在保存成功或点击「验证连接」时发送。打开云服务页不请求模型列表。ASR、LLM、TTS 标签只标出已接入的能力，型号和专用参数在各自的功能页选择。
- 成功读取格式正确的模型列表即可通过，包括列表为空或没有 VoiceX 适配型号的情况。实际测试任一模型成功也会通过。单个型号缺少权限不影响其他型号。检查不调用推理，不发送音频、历史、提示词或朗读文本。
- [验证状态](../crates/voicex-gpui/src/shell/services/checks.rs)按连接 ID 和修订号写入本机 `user_config.connection_checks_v1`。启动只读本机记录，不联网验证。只保存结果类别和权限异常的能力，不保存密钥、请求、响应或正在验证的中间状态。换密钥、编辑连接或删除时移除旧版本结果。
- 灰点表示尚未验证，蓝点表示正在验证，绿点表示上次验证通过，红点表示认证失败。验证接口权限不足、超时或限流时会提示本次失败，保留之前的明确结论。没有明确结论时显示黄色。
- 模型调用明确返回凭据失效（如 HTTP 401）时，更新实际使用的连接。HTTP 403 只在相应的 ASR、LLM 或 TTS 标签上提示「调用未获授权」，仍允许选用其他模型和重试。对应功能测试成功会清除该项提示，手动验证连接成功会重置整条连接的提示。网络、代理和限流错误不标记密钥失效。
- [百炼](https://help.aliyun.com/zh/model-studio/list-models)、Gemini 和 Anthropic 的验证请求只取第一页，页大小为 1。其他大语言模型连接只发一次目录请求。自定义兼容连接仅向配置的 HTTPS 或本机回环地址查询，不跟随重定向。
- [豆包语音](https://console.volcengine.com/speech)只进行 [WebSocket 建连](https://docs.volcengine.com/docs/doubao-voice/bidirectional-streaming-text-to-speech-websocket?lang=zh)，收到 ConnectionStarted 后结束连接。检查使用 Seed-TTS 2.0 资源，不创建合成会话。只有识别权限时可通过识别测试确认连接。
- [百度](https://cloud.baidu.com/doc/SPEECH/s/rmwdj6ina)复用实时 ASR 接口，发送 `START` 和 `CANCEL`，只接受正常关闭或明确的取消回执。仅凭 WebSocket 升级无法判断鉴权成功。服务端返回 `-3004` 时提示权限不足。
- OpenAI 的官方连接可分别绑定识别、语言模型和朗读，朗读沿用所选连接的地域。兼容网关不作为朗读连接。连接检查沿用模型目录请求，不能确认具体模型的 Realtime 权限。实际朗读使用 [Realtime WebSocket](https://developers.openai.com/api/docs/guides/text-to-speech)，只发送朗读文本和风格，不启用麦克风。同一次朗读复用连接，各段独立生成。模型和音色见 [OpenAI 朗读目录](../assets/config/reading/openai.json)。
- AssemblyAI 的识别与朗读可绑定同一连接。地域默认美国，可选欧洲。向所选地域申请有效期 1 秒的 [Dictation 临时令牌](https://www.assemblyai.com/docs/temporary-tokens)，仅在 HTTP 200 且令牌为非空字符串时通过，随即丢弃。HTTP 404 仅在响应明确包含 `detail: Invalid API key` 时表示凭据失效。验证不检查余额或具体型号权限。实时识别返回 1008 并提示并发超限时按限流处理。
- [ElevenLabs](https://elevenlabs.io/docs/api-reference/tokens/create)申请 Scribe 单次令牌，取得后立即丢弃，不读取用户资料或建立识别会话。
- Google 服务账号和 Azure Speech 走令牌交换，[腾讯云](https://cloud.tencent.com/document/api/1312/66098)通过 STS GetCallerIdentity 查询调用者身份，使用必填的 `X-TC-Region`，不改变识别配置。[Cohere](https://docs.cohere.com/reference/check-api-key) 校验 Key。其他内置语音连接尝试读取模型列表。

## 本地模型目录

macOS 正式版与日常开发版共用 `~/Library/Application Support/com.voicex.models/`。应用取得实例锁后，若旧的 `com.voicex.app/models/` 存在且新目录不存在或为空，便在同一文件系统上直接改名。已有模型、运行库、缓存、安装记录和未完成下载一起保留。数据库、同步凭据和录音仍在 `com.voicex.app/`。

- macOS 扫描下载的动态库或辅助程序时，可能撤销同一 `.app` 目录树下的文件句柄，包括 SQLite 的共享内存映射。新增本地引擎统一使用 [models_dir](../crates/voicex-gpui/src/profile.rs) 返回的路径。
- 迁移失败时界面会报告错误，修复目录问题并重启后重试。旧版本只识别旧路径。若回退后新旧目录均有文件，升级时使用新目录，保留旧目录并写入警告日志，不自动合并。
- Windows 和 VoiceX Lab 继续使用各自数据目录下的 `models/`。手工备份或恢复 Mac 正式版时，模型和应用数据需分开处理。

## 存储约定

[连接与任务](../crates/voicex-core/src/settings/services.rs) 在本机 SQLite 的 `user_config.app_settings` 中保存。程序读取时把选定连接的凭据提供给原有适配器，写入时清空旧字段的凭据副本。连接不进入知识同步。凭据沿用本机数据库存储，数据库和快照都包含敏感数据，请勿随日志或问题报告上传。

新增服务时，统一维护凭据字段映射、跨服务可用条件和对应适配器的校验。共享时核对产品、协议、目标地址、地域和业务空间。自定义节点按 ID 区分。同名、相同型号或密钥文本相同都不足以认定目标相同。连接不可用时应提示重新选择，不自动切换账号。

## 百炼连接

[连接与范围规则](../crates/voicex-core/src/settings/services/capabilities.rs)按供应商归类，按连接 ID 保存授权。北京的百炼连接可供 Qwen ASR、Fun-ASR、千问 LLM 和阿里云 TTS 使用。新加坡连接不向当前仅支持国内地址的 TTS 传递密钥。自定义网关保留原协议和地址，不使用官方发现接口。

- 修改百炼业务空间 ID 可沿用同地域的 Key，会清除原空间的识别词表引用。切换地域需重新填写 Key 和所需业务空间 ID。北京切到新加坡时，确认保存会解除本连接的百炼朗读绑定，保留兼容的识别和语言模型绑定。
- [百炼模型查询](../crates/voicex-core/src/llm/catalog/bailian.rs)验证时不区分能力，不枚举业务空间权限。只有大语言模型页需要候选列表时才按文本和推理能力分页查询，保留手填型号及原有的模型缓存机制。语音识别和朗读沿用各自的适配列表。
- 识别页内同一官方连接只出现一次。在实时模型中切换 Qwen 和 Fun-ASR 时，按型号选择适配器。录后精修和批量模式使用支持这两种模式的千问型号。需要业务空间 ID 时到「管理连接」补充。

## 火山引擎连接

「云服务」把同一供应商的多条授权列在「火山引擎」下。新建仅提供豆包语音和火山方舟的 API Key。已有 App ID 和 Access Token 连接可以继续使用和修改，原有连接 ID、名称、用途和凭据保持不变。豆包语音和火山方舟分别管理权限，语音连接之间也只在用户选择后共享。配置一条语音连接后，可在语音识别和朗读页选择同一条连接。

| 接入方式 | 语音识别 | 朗读 | 大语言模型 |
| --- | --- | --- | --- |
| [豆包语音 API Key](https://docs.volcengine.com/docs/doubao-voice/api-key-usage?lang=zh) | 1.0、2.0 | Seed-TTS 2.0、[3.0](https://docs.volcengine.com/docs/doubao-voice/seed-tts-3-0-intro?lang=zh) | — |
| [豆包语音旧版 App ID 和 Access Token](https://docs.volcengine.com/docs/doubao-voice/old-version-console-authentication-reference-example?lang=zh) | 1.0、2.0 | Seed-TTS 2.0 | — |
| [火山方舟 API Key](https://docs.volcengine.com/docs/ark/manage-api-keys?lang=zh) | — | — | 对话模型和手填接入点 |

- [识别模型](https://docs.volcengine.com/docs/doubao-voice/bidirectional-streaming-automatic-speech-recognition-websocket?lang=zh)按时长和并发分别选择。识别和朗读的型号在各自的功能页选择。连接编辑页隐藏资源 ID，保留已有的自定义资源。切换到旧版连接时朗读选用 2.0，切回新版连接时恢复该连接的型号和音色。
- 官方方舟连接可查询 [Models API](https://docs.volcengine.com/docs/ark/models-api?lang=zh)，筛选兼容对话接口的候选型号。目录缺失的手填接入点 ID 仍可使用。测试通过只对本次会话中对应连接、修订号和型号生效。
- [连接映射](../crates/voicex-core/src/settings/services/volcengine.rs)沿用旧存储标识，`asr:volcengine` 表示 App ID 和 Token，`tts:volcengine` 表示语音 Key。共享后额外的资源和识别模式使用 `volc_peer` 保存，不复制密钥。自定义识别地址不能用于共享。退回不支持共享的开发版前，应先解除跨服务绑定或切回原连接。

## 首次升级

[数据库迁移](../crates/voicex-core/src/storage/mod.rs) 将旧库升级至版本 3。版本 0 或 1 在同一目录保留 `voicex.pre-services.sqlite3`。从版本 2 升级时另存 `voicex.pre-bailian.sqlite3`，不会覆盖之前的快照。这是包含已提交 WAL 数据的完整数据库副本，需预留相应空间。外部录音、模型文件不在副本中。无版本旧库先执行版本 1 的基础迁移。版本 3 的转换、回读校验和版本写入在同一事务内完成。

版本 2 里因业务空间或识别协议分开的百炼连接，在官方地域一致、密钥相同且配置互补时合并。不同地域、不同密钥、手工命名、业务空间冲突或存在偏好冲突时保留独立连接。合并时同步更新任务绑定和历史参数偏好。

旧版指定了朗读专用大模型时，三个朗读文本任务均保留独立选择，即使恰好与原默认值相同。旧版选择跟随时继续跟随。升级失败时请保留原库和快照，根据错误检查可用空间、文件权限和数据完整性。不要手动修改版本号。

## 离线恢复

先完全退出 VoiceX 和访问同一数据库的工具。以下命令在仓库根目录执行，把路径换成目标数据目录内的 `voicex.db`。先检查快照时间和完整性。下列命令默认使用升级到统一连接之前的快照。**如需回退到版本 2，请在数据库路径后添加 `--pre-bailian`，放在 `--restore` 或 `--delete-snapshot` 之前。**

```sh
cargo run -p voicex-core --features sync-repair --bin voicex-settings -- "/absolute/path/voicex.db"
```

**恢复会把设置、历史和同步状态一起退回快照时刻。** [恢复工具](../crates/voicex-core/src/bin/voicex-settings.rs) 先在同目录保留当前库的副本 `voicex-before-rollback-*.db`，再从快照恢复。可从终端输出找到保留副本的路径。需要降级时，恢复完成后使用旧版客户端。重新启动新版会再次执行迁移。

```sh
cargo run -p voicex-core --features sync-repair --bin voicex-settings -- "/absolute/path/voicex.db" --restore
```

打开版本 3 数据库时会清理已满七天的升级快照。恢复前另存的副本需要自行保管和清理。确定无需回退时，可提前删除升级快照。

```sh
cargo run -p voicex-core --features sync-repair --bin voicex-settings -- "/absolute/path/voicex.db" --delete-snapshot
```
