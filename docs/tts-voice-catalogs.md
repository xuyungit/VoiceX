# TTS 音色列表

截至 2026-12-16，Azure 区域音色和阿里云自定义音色已接入。两家接口通过本地模拟验证，真实账号的访问权限和返回结果待验证。

| 引擎 | VoiceX 当前来源 | 动态查询可行性 |
|---|---|---|
| macOS 系统语音 | [本机枚举](../crates/voicex-desktop/src/tts/mac_system.rs) | 已通过 [AVSpeechSynthesisVoice](https://developer.apple.com/documentation/avfaudio/avspeechsynthesisvoice/speechvoices%28%29?language=objc) 获取设备可用音色。 |
| Edge | [在线获取](../crates/voicex-desktop/src/tts/edge.rs) | 已用 Edge 朗读服务拉取。此实现依赖浏览器服务协议，与 Azure Speech 的订阅接口分开维护。 |
| Azure Speech | 区域列表和 [12 个精选音色](../crates/voicex-desktop/src/tts/azure.rs) | 使用[区域端点](https://learn.microsoft.com/en-us/answers/questions/2282383/i-am-using-text-to-speech-service-i-have-selected)和已有语音密钥。按 [REST 文档](https://learn.microsoft.com/en-us/azure/ai-services/speech-service/rest-text-to-speech) 解析 ShortName、LocalName 和 Locale。查询成功后优先展示区域内可用的精选音色。 |
| 阿里云百炼 | [按模型选择预置音色](../crates/voicex-desktop/src/tts/aliyun.rs)，追加账号自定义音色 | [复刻](https://help.aliyun.com/zh/model-studio/voice-clone-design-http-api)和[设计](https://help.aliyun.com/zh/model-studio/voice-design-api-references)共用分页查询。仅列出状态为 OK、匹配当前目标模型的音色。[Qwen-Audio 系统音色](https://help.aliyun.com/zh/model-studio/qwen-audio-tts-voice-list)仍由本地维护。[CosyVoice 3.5 Flash](https://help.aliyun.com/zh/model-studio/cosyvoice-tts-http-api) 只用自定义音色。 |
| 火山引擎 | [Seed-TTS 2.0 和 3.0 分表](../assets/config/reading/volcengine_voices.json) | [ListSpeakers](https://docs.volcengine.com/docs/doubao-voice/list-speakers-large-model-sound-list-new-interface?lang=zh) 支持分页查询，文档列出 1.0、2.0，示例使用 OpenAPI 签名。未确认能用现有合成 API Key 获取[默认 3.0 的预置音色](https://docs.volcengine.com/docs/doubao-voice/voice-list-3-0-1?lang=zh)。 |
| 小米 MiMo | [9 个预置音色](../crates/voicex-desktop/src/tts/mimo.rs) | [MiMo-V2.5-TTS 接口](https://mimo.mi.com/docs/zh-CN/api/audio/tts-post)使用预置 ID。未找到公开枚举接口，保留本地表。 |
| DeepSeek | [stella 和 tide](../crates/voicex-desktop/src/tts/deepseek.rs) | [合成接口](https://api-docs.deepseek.com/zh-cn/api/tts/)列出两个可选值。未找到公开枚举接口，保留本地表。 |

## 刷新与保存

Edge、Azure Speech 和支持自定义音色的百炼模型共用[本地缓存](../crates/voicex-gpui/src/reading/voices.rs)。进入朗读设置或切换引擎时，客户端先显示已有音色。上次查询成功后 24 小时内直接复用，重启后仍然有效。满 24 小时后，下次打开或切换时在后台更新。点刷新可随时重新查询。同一列表正在查询时，切回会复用这次请求。

Edge 首次加载需要联网，无需密钥。Azure 按区域和密钥区分列表，百炼按模型和密钥区分列表。没有缓存时，仍可使用引擎提供的本地预置项。刷新期间和刷新失败后，已有音色仍可选择，已保存的音色 ID 不变。

缓存保存在当前用户的本地数据库，最多保留 32 份列表，不参与同步。缓存使用配置的 SHA-256 摘要作为索引，内容只包含获取时间、音色 ID、名称和语言，不另存密钥。

[查询实现](../crates/voicex-desktop/src/tts/catalog.rs)沿用各自合成服务的主机。Azure 使用区域域名，阿里云使用北京地域的 DashScope 公共域名。阿里云适用模型为 Qwen-Audio 3.0 / 3.1 TTS Flash、Qwen-Audio 4 TTS 和 CosyVoice v3 / v3.5 Flash。Qwen3-TTS Flash 保留预置列表。自定义音色未提供语言信息，普通朗读和翻译朗读都可选择。百炼和 Azure 在常用音色、译文音色列表末尾提供「自定义音色」，选中后可输入音色 ID。选择预设音色会收起输入框，译文音色也可选择「跟随声音设置」。

## 验证

`cargo xtask test` 覆盖数据库重开、缓存过期、并发请求复用、刷新失败、刷新时打开选择器、音色筛选和手填 ID。`cargo xtask integration` 另外使用本机 HTTP 服务验证请求格式、分页、去重、空列表和鉴权失败。

如需在线验证，使用有权访问目标服务的测试账号。将 `VOICEX_PROBE_DB` 指向测试数据库，按需设置 `VOICEX_PROBE_ONLY` 为 `azure` 或 `aliyun`。下列命令只读加载配置，向相应服务查询音色，输出数量和状态，不发起合成。阿里云探测统计匹配 CosyVoice v3.5 Flash 的音色，零条也是有效结果。

```sh
cargo test --locked -p voicex-gpui --bin voicex-gpui --features provider-audit provider_audit::voice_catalogs -- --exact --ignored --nocapture
```
