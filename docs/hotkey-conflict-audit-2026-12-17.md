# VoiceX 快捷键冲突检测调研（2026-12-17）

基线为 `main` 的 `340436a`（v0.24.0）。Windows 11 注册探测和按键路由回放已完成。macOS 结论来自本次提供的主线程实测报告及源码复核。以下表格和建议保留基线状态，改动后的结果见文末复测。

**先看复测。** [Windows](#改动后复测) 和 [macOS](#macos-合并后复测) 分别记录了改动后的行为。[代码审查后的修正](#代码审查后的修正)进一步说明了复制和粘贴禁用、重复绑定与可确认风险的区别。下方旧版缺口用于对照，不能直接当作待办。

## Windows 11 实测范围

Windows 11 专业版 26H2，x64，构建 26300.10253。Explorer 与探针在同一交互会话。用户语言配置含美式英语键盘、微软拼音、微信输入法。保留当时的常驻软件和系统设置。

临时 Rust 程序直接编译仓库的 [冲突检测](../crates/voicex-desktop/src/hotkey/conflict.rs)、[键码与匹配](../crates/voicex-desktop/src/hotkey/keys.rs)、[设置](../crates/voicex-core/src/settings/hotkey.rs) 和 [rdev 键表](../crates/voicex-desktop/vendor/rdev/src/windows/keycodes.rs)。从 [GPUI 快捷键](../crates/voicex-gpui/src/hotkey.rs) 和 [设置录制](../crates/voicex-gpui/src/inputs.rs) 原样提取录制、路由和支持性判断，按以下方法复核。

1. 用内存事件按顺序按下修饰键和主键，再释放主键。走 `windows_press → route → Recorded → supported`。假定没有 VoiceX 内部重复绑定。取消和不支持的样本不进入产品冲突检查。
2. 在探针主线程运行真实的 `conflict::check`。另用独立 ID 对原始 VK 和 Win32 修饰位做一次 `RegisterHotKey` 对照。每次成功都立即注销并检查返回值。另行短暂占用 Ctrl+Alt+Shift+F24，确认占用时返回 Registered，释放后返回 None。
3. 将可保存的结果绑定为听写键，在启用状态回放主键。对数字键和纯修饰键另做交叉回放。三轮各 1,186 行，逐字节一致。

这里的“可录制”表示**在事件送达后**代码接受该快照。未向桌面发送按键，未测试真实输入法消费、系统安全组合能否送达、其他钩子顺序或 GUI 端到端行为。Windows 10、其他 Windows 11 构建和不同输入法设置仍待复核。以下数量是探针样本数，不能用于计算用户冲突发生率或检测召回率。

| 样本 | 数量 | 现有路径与结果 |
| --- | ---: | --- |
| 62 个主键 × 16 种修饰集合 | 992 | 142 Registered，16 System，834 None |
| 左右 Shift、Ctrl、Alt、Win 单键及任意两个不同键按顺序组合 | 64 | 8 单键和 56 个有序组合全部早退为 None |
| 25 个未支持主键 × 5 种修饰集合 | 125 | 键码 0，拒录 |
| Esc × 5 种修饰集合 | 5 | 取消录制 |

62 个主键为 A–Z、主键盘 0–9、小键盘 0–9、Space、Enter、Tab、Backspace、F1–F12。16 种修饰集合为 Win、Ctrl、Alt、Shift 的全部子集。边界样本使用无修饰、Win、Ctrl、Ctrl+Alt、Ctrl+Shift。所有实际进入 Win32 的产品检查只出现成功和错误 1409，未见其他错误。

## 哪些提示已覆盖，哪些仍然缺失

| 场景 | 本机结果 | 对产品的意义 |
| --- | --- | --- |
| Win+H、Win+V、Win+Space、Win+Tab、Win+Shift+S/R、Win+Ctrl+D/F4、Win+Alt+R/G/T | Registered | 已有提醒。Win+H 可补充“Windows 语音输入”，Win+Space 可说明切换输入语言。无法从 1409 推断功能是否开启或占用者身份。 |
| Alt+F4、Alt+Tab、Alt+Shift+Tab、Ctrl+Alt+Tab | Registered | 修正原先对 Alt+F4 的预测。本机已有提醒，其他环境可用常见窗口操作规则补充。 |
| Alt+Space、Alt+Enter、Ctrl+F4、F1/F2/F5/F10/F11 | None | 仍可能影响窗口菜单、属性、关闭文档、帮助、重命名、刷新或全屏。 |
| 单按左右 Win、Alt、Shift、Ctrl | None | 跳过探测。开始菜单、菜单栏、中英切换之外，还会影响以该键起手的更长组合。 |
| Ctrl+Space、Shift+Space、Ctrl+Shift+F、Ctrl+Shift+0–9 | None | 前两项有微软文档依据。简繁切换和指定布局依输入法及配置变化，不宜一律声称已启用。 |
| Alt+Shift、Ctrl+Shift，含反序和左右键 | None | 跳过探测。独立 Win32 对照也均注册成功。只改早退条件仍会漏掉。 |
| Ctrl+C/V/X/Z/Y/A/S/F/H/P/N/O/W/T/R/L/K、Ctrl+Shift+Z/T、Ctrl+Tab、Ctrl+Shift+Tab、Ctrl+Backspace、Ctrl+Enter | None | 复制、粘贴、撤销、保存、切换标签页等常用操作缺少提示。 |
| 裸字母、数字、Space、Enter、Tab、Backspace 及各自只加 Shift | None | 都可保存。启用后，匹配的按下事件可直接开始听写，影响打字、换行、导航或删除。 |
| Ctrl+Alt+字母或主键盘数字 | W 为 Registered，其余 None | 本机也检出了 Alt+A。不要把这些本机占用写进通用表。AltGr 只在相关布局上构成字符输入风险。 |
| F12 的全部 16 种组合 | System | 由项目固定规则返回。独立对照中仅裸 F12 和 Shift+F12 返回 1409，另 14 组含 Ctrl+Alt+F12 均能注册。 |
| Ctrl+Alt+Win+Space/R/T | None | 分别为旧版听写键、当前普通朗读和翻译朗读默认键。本机未发现注册冲突。 |

当前用户的传统输入法热键配置中还能读到 Ctrl+Space、Shift+Space、Ctrl+句点和 Ctrl+Shift+0 等条目。**配置存在、当前输入法实际响应、全局注册失败是三件不同的事。** 不建议将这些注册表值作为当前输入法行为的唯一判断依据。

**拒录边界。** CapsLock、PrintScreen、Delete、四个方向键、Home/End、PageUp/PageDown、Insert、常用标点和小键盘小数点在本次样本中均为键码 0。Win+句点、Win+分号、Win+方向键、Win+PrintScreen、Ctrl+Alt+Delete 的独立对照返回 1409，Ctrl+句点和裸 PrintScreen 可注册。它们均未进入产品检测。Ctrl+Shift+Esc 若送达则取消录制。扩展支持范围前无需为这些键增加不可达的提示规则。

### 142 项 Registered 完整分组

每行将左列与右列各主键组合，数字均指主键盘。未列出的主样本除 F12 外均为 None。此表用于复核本机差异，不能直接转成静态规则。

| 修饰集合 | 主键 | 数量 |
| --- | --- | ---: |
| Alt | A、Tab、F4 | 3 |
| Ctrl+Alt | W、Tab | 2 |
| Alt+Shift | Tab | 1 |
| Ctrl+Alt+Shift | Tab | 1 |
| Win | A–Z 除 J、Y，0–9，Space、Enter、Tab、Backspace、F1、F11 | 40 |
| Win+Alt | B、D、F、G、K、M、P、R、T、W、Y，0–9，Tab | 22 |
| Win+Ctrl | C、D、E、F、L、M、N、O、P、Q、S、V，0–9，Space、Enter、Backspace、F4 | 26 |
| Win+Shift | A、C、F、M、P、R、S、T、V、W，0–9，Space、Enter | 22 |
| Win+Alt+Shift | Tab | 1 |
| Win+Ctrl+Shift | B、L、X，0–9，Space | 14 |
| Win+Ctrl+Alt+Shift | D、L、N、O、P、T、W、X、Y，Space | 10 |

## 回放发现的两个绑定问题

### 相同设置可能得到两种检测结果

录制 Win+主键盘 1 得到 Registered，录制 Win+小键盘 1 得到 None。两者都显示 Win + 1，都保存为 `305|256|0`。双向回放验证，保存任一后再按另一位置的 1 都返回 Start。原因是探测使用原始 VK，持久化和触发使用合并后的数字编号。

本机 Win、Win+Alt、Win+Ctrl、Win+Shift、Win+Ctrl+Shift 五组各有 10 对差异，合计 **50 个绑定**。建议保留已有存储格式，在录制完成时对该绑定实际匹配的两种 VK 做探测。任一占用就提醒，只展示一次。键位等价关系与 [keys.rs](../crates/voicex-desktop/src/hotkey/keys.rs) 共享。macOS 也合并数字键，需单独复核主键盘和小键盘差异。

### 修饰键会在用户按完组合之前触发

录制阶段保留最后一次按下的候选，首次释放时完成。运行阶段在主键**按下**时匹配。回放结果如下。

| 已保存 | 后续输入 | 路由结果 |
| --- | --- | --- |
| 左 Shift | 左 Shift → A | Shift 已返回 Start，A 随后放行 |
| 左 Ctrl | 左 Ctrl → C | Ctrl 已返回 Start，C 随后放行 |
| Ctrl → 左 Shift | Ctrl → 左 Shift → F | 在 F 之前已返回 Start |
| Ctrl → 左 Shift | 左 Shift → 左 Ctrl，或左 Ctrl → 右 Shift | 未命中 |
| Ctrl → 左 Shift | 右 Ctrl → 左 Shift | 命中。主键保留侧别，先按的 Ctrl 只保留类别 |
| 左 Shift → 右 Shift | 单按右 Shift | 两者都保存为 `60|0|0`。Windows 当前无法表达同类双侧同时按下 |

建议仅为风险提示归并 Ctrl+Shift / Shift+Ctrl 等顺序，保留实际绑定的主键、左右侧和顺序。用 `own_modifier_bit` 补回主键自身的位，并保留独立的 Fn 状态。跨类别组合可提示输入法风险，同类双侧应在录制阶段识别并说明限制。后者到达 `conflict::check` 时已经丢失信息。单键或纯修饰组合还可能提前触发 VoiceX 的另一条长组合，现有内部查重只比较完整绑定。可先给出提示，无需改变按住说话的启动时机。

## 两个平台的优化建议

### 第一阶段，补充有明确后果的提示

保留 [captured](../crates/voicex-gpui/src/inputs.rs) 的顺序。Esc 取消、不支持的键拒录、VoiceX 已启用功能之间的重复绑定继续阻止保存。其余候选在录制结束后做一次综合判断。**在修饰键早退之前执行常用规则**，只让不适合调用注册 API 的按键跳过该 API。不要把规则判断放进每次键盘回调。

| 优先级 | 共用规则 | Windows | macOS |
| --- | --- | --- | --- |
| 高，正常输入 | 裸字母、数字、空格、回车、Tab、退格，Shift 加字符，Shift+Tab 等常用导航 | 同时覆盖两排数字，探测所有等价 VK | 加入可录制标点和方向键，区分物理 Fn |
| 高，输入法和修饰键 | 单按 Shift、Shift+Space，提示可能受输入法设置影响 | Ctrl+Space、Alt+Shift、Ctrl+Shift、单按 Win/Alt/Ctrl | Caps Lock、Fn、Ctrl+句点。Fn+D 提醒系统听写，Fn+E 提醒表情面板 |
| 高，编辑和窗口 | 用平台常用编辑修饰键加 C/V/X/Z/A/S/F/P/N/O/W/T/R/L/K，另加 Ctrl+Tab 和 Ctrl+Shift+Tab | Ctrl 为编辑修饰键。补 Ctrl+Y、Ctrl+Shift+Z/T、Ctrl+Backspace、Alt+F4/Space/Tab、Win+H/Space/L | Cmd 为编辑修饰键。补 Cmd+Shift+Z、Cmd+Q/H/逗号、Ctrl+Cmd+Q/F、Option+Cmd+W/H |
| 次优先，依赖场景 | 仅在用途明确时补充，避免每次录制都提示 | Ctrl+Shift+F、Ctrl+Shift+数字、AltGr 布局的 Ctrl+Alt+字符、F1/F2/F5/F10/F11、Alt+Enter | 键盘顶排的媒体和听写功能、部分输入法的自定义切换、Cocoa 文本操作 |

建议在现有 hotkey 模块集中维护键位和用途，GPUI 只负责中英文文案。规则精确匹配完整修饰集合和 Fn 状态。可以共用编辑键集合，用平台增量表达差异。首版不需要外部规则文件、后台枚举应用或读每种输入法的私有设置。

**系统证据和常见用途分别记录。** Windows 1409 只证明此次注册冲突。macOS 启用的符号快捷键可提供系统配置证据。常用规则只描述可能被影响的操作。命中多项时，在 [现有确认区](../crates/voicex-gpui/src/shell/inputs.rs) 合并成一次提示，沿用“重新录制 / 仍然使用 / 取消”。没有命中时沿用直接保存。探测失败继续记录错误并明确告知用户，不要被静态提示遮住。

| 情况 | 建议文案 |
| --- | --- |
| Win+H 且返回 1409 | 此组合已被注册，通常用于 Windows 语音输入。 |
| Shift+Space 返回 None | 部分输入法用此组合切换全角和半角。 |
| 单按左 Shift | 按下左 Shift 就会触发，可能影响大写输入和中英切换。 |
| Ctrl+V 返回 None | 用作全局热键后，可能无法在其他应用中粘贴。 |
| 裸 A 返回 None | 按 A 就会触发，可能无法正常输入这个字母。 |

以 [GPUI 实际加载的设置](../crates/voicex-gpui/src/inputs.rs) 为准。两平台没有已保存听写键时都用 [F8](../crates/voicex-gpui/src/hotkey.rs)。普通朗读和翻译朗读在 Windows 默认使用 Ctrl+Alt+Win+R/T，在 macOS 默认使用 Option+Cmd+R/T。保留右 Command 和 Ctrl+Alt+Win+Space 作为兼容性样本。重新录制默认键也要照常检查系统占用。macOS 录制 F8 时会提示功能键用途，Windows 没有针对裸 F8 的静态提示。

### 需要修正或进一步验证的判断

- **Windows F12。** 微软说明 F12 始终为调试器保留，没有给出“仅裸键”的例外。本机 Shift+F12 也返回 1409。建议保留 F12 系列风险提示，措辞改为“F12 可能与调试器冲突”。不要把所有组合都显示为已被系统占用，也不要仅因某次能注册就认定长期安全。
- **macOS Fn。** [Quartz](../crates/voicex-desktop/src/hotkey/quartz.rs) 已为自身携带 SecondaryFn 的按键查询物理 Fn，[冲突判断](../crates/voicex-desktop/src/hotkey/conflict.rs) 对这类键却忽略符号表里的 Fn 位，且已有单测明确覆盖此行为。所提供报告中的 Option+Left、裸方向键值得复核。先对照实际按键事件、符号表和系统动作，覆盖方向键、Option+方向键、Ctrl+方向键及 F11/F12 的带 Fn 和不带 Fn 情况。不能仅凭符号表中的标记断定物理 Fn 必需，直接要求全量相等可能漏掉 Mission Control 等已有命中。
- **失焦。** [窗口激活观察](../crates/voicex-gpui/src/main.rs) 已发送 Blur，[leave_controls](../crates/voicex-gpui/src/inputs.rs) 会取消录制。关闭到托盘也会走 Blur。建议先在 Recording 状态区分失焦和用户取消，提示“窗口失去焦点，录制已取消，原设置已保留”。点击别的窗口也会失焦，接收焦点的应用不能据此认定为热键占用者。若展示应用名，只陈述焦点去向，并核对请求 ID，避免过期事件清除新录制或覆盖 Review。
- **跨平台编辑键。** VoiceX 在部分选区读取和粘贴路径也会合成复制或粘贴操作。将 Ctrl/Cmd+C、V 设为全局键后是否会干扰自身流程，需在隔离环境验证。当前回放未覆盖剪贴板和实际注入。

### 第二阶段，验证边界再扩展

1. 默认单测只检查稳定行为。覆盖纯修饰顺序与侧别、额外修饰位不误命中、数字键等价、系统探测错误仍可见、默认键没有静态误报，确认和取消各只处理当前请求。
2. 将系统占用清单保留为人工对照，避免将 1409 的机器相关结果固定成 CI 断言。补测 Windows 10、另一版 Windows 11、微软拼音与微信输入法切换、AltGr 布局、游戏栏和剪贴板历史开关。macOS 补测实体 Fn 及功能键设置。
3. 若决定支持 Windows 标点和方向键，先设计不与现有存储冲突的键码映射及显示名称，再补 Win+句点、Ctrl+句点、Win+方向键等规则。若要改为松开修饰键后才触发，需单独评估按住说话延迟和组合取消行为。

## 改动后复测

Windows 已实现录制结束时合并系统注册结果和常见用途提示。两排数字键使用相同的探测顺序。另为 25 个导航、标点和小键盘按键分配独立键码，包含 Home、Page Up、Page Down、反引号和反斜杠。新增按键按 6 种修饰组合回放，共 150 项。此前不支持的键仍需逐键确认，不能直接使用原始 VK 作为存储值。

### Ctrl+F8 的两种不同问题

- **已修复并回放验证**。F8 仍按住时再按 Ctrl，原来的候选键会被 Ctrl 覆盖。修复后，左右 Ctrl、两种按下次序和两种松开次序一共 8 种情况均得到 `119|4096|0`。启用该绑定后，按住 Ctrl 再按 F8 可触发。
- **已观察到输入未送达，具体拦截位置待确认**。Windows 报告当前会话的 [WTSClientProtocolType](https://learn.microsoft.com/en-us/windows/win32/api/wtsapi32/ne-wtsapi32-wts_info_class) 为 2（RDP）。在独立前台窗口中，左 Ctrl 持续按住 3.924 秒，依次轻按 F9、F8、F9，期间无失焦。键盘钩子、原始输入和窗口消息都只收到一次 F9，没有收到 F8。原始输入也没有 F8 扫描码。另在 Windows 端模拟 Ctrl+F8 与 Ctrl+F9，两组均可识别。二者在本次注册探测中均能注册。

注册探测只能说明当前会话是否允许注册。远程客户端、本地系统或输入链路可能在按键到达应用之前处理它。仅收到 Ctrl 时，应用无法推断还按过哪个键。建议对照本地控制台和远程会话，避免将单次未送达写成 Windows 通用冲突规则。

## macOS 合并后复测

测试机器运行 macOS 27.2.1（26B131）。在主线程直接调用仓库的 Rust `conflict::check`，对 75 个 Quartz 键码、12 种修饰位和两种 Fn 状态组成的 1,800 个快照进行检查。以下数量是程序输入组合的统计，其中包含不一定能由实体键盘产生的组合。没有向桌面发送这些键盘事件。

| 探测结果 | 数量 |
| --- | ---: |
| 符号表明确匹配 | 30 |
| 瞬时注册发现占用 | 8 |
| 符号表匹配但 Fn 含义有歧义 | 65 |
| 未发现注册冲突 | 1,697 |
| API 错误 | 0 |

另用独立进程短暂独占 Control+Option+Command+Shift+F18，运行同一产品检测时返回 Registered，释放后再次检测返回 None。所有成功的探测注册均立即注销。

| 场景 | 修复后的本机结果 |
| --- | --- |
| Command+Space、Control+Space | 明确系统快捷键，附聚焦或输入源切换提示 |
| 裸方向键、Option+Left | 符号表带 0x20000，普通 Carbon 注册成功，提示可能与系统重叠及光标移动用途 |
| Control+Left、F11 | 同样带 0x20000，普通注册实际返回 -9878，提示已被注册 |
| Fn+Left、Fn+F11/F12 | 符号表无法区分物理 Fn 和键本身的标记，提示可能重叠；跳过不支持实体 Fn 的注册 API |
| F12 | 普通注册成功，保留符号表歧义及功能键用途提示 |
| Control+主键盘 1、Control+小键盘 1 | 前者 Registered，后者 None；现有 macOS 实际事件以独立键码持久化，继续保留两者的独立含义 |
| 小键盘数字、Enter、小数点、Home/End、Page Up/Down、Forward Delete | 原始 Quartz 键码继续按既有格式保存，补齐打字或导航风险判断 |
| Fn+E、Option+Command+R/T、右 Command | Fn+E 有表情用途提示；朗读默认组合没有占用或常用规则告警；右 Command 无注册占用，有按下即触发的提示 |

录制逻辑使用 Quartz 事件回放复核 Control+F8、Fn+F8 的两种按下及释放顺序，Control 分别测试左右两侧。录制消费 Fn 按下后，使用当前录制所持有的 Fn 状态补足随后 F 键的物理状态。Caps Lock 的 `FlagsChanged` 表示锁定状态变化，无法成对描述按住与松开，因此录制时立即提示选择其他键并保留原设置。已有 Caps Lock 绑定会保留在存储中，加载时标为不可用。

针对 VoiceX 自身模拟输入，额外运行真实 HID 事件探针。仓库 rdev 钩子分别收到本进程和独立子进程发送的 F18 按下、松开事件，四次都正确获得来源 PID。应用钩子据此放行自己的复制、粘贴和模拟打字事件，避免再次进入全局热键和录制逻辑。探针消费测试键，未改变真实应用的剪贴板或输入内容。

GPUI 设置页的交互回归覆盖听写和朗读两处确认区，含已注册与 Fn 歧义提示、重新录制、仍然使用、取消。`cargo fmt --all -- --check`、`cargo xtask check` 通过，`cargo xtask test` 共 978 项通过、53 项按配置忽略。实体 Fn/Globe 键、Caps Lock 实际按键状态、输入法切换和真实听写、朗读及文本注入仍需人工端到端验证。本次保留即时按下触发语义，也保留原有正在使用的正式 VoiceX 实例。

Apple 常用快捷键说明见 [Mac 键盘快捷键](https://support.apple.com/en-us/102650)。

## 代码审查后的修正

- 复制和粘贴已从常见用途提醒改为禁止绑定。Windows 精确匹配 Ctrl+C、Ctrl+V，macOS 精确匹配 Cmd+C、Cmd+V。听写和各朗读模式只提供「重新录制」和「取消」。带额外修饰键的组合继续按原规则检查。已有的复制和粘贴绑定保留在存储中，加载时停用并提示重新录制。
- 等待确认时保留当前绑定，听写和朗读可以继续使用。会话进行中暂时禁用确认区按钮，停止操作优先结束会话。录制新热键时继续独占按键。
- 录制、恢复默认或重新启用朗读时，如果两个功能使用完全相同的热键，当前热键行会标出两个功能，只提供「重新录制」和「取消」。原设置保持不变。系统占用、常见用途和修饰键提前触发的提示也显示在该行，允许选择「仍然使用」。
- Windows 录制时同时按下同一种修饰键的左右两侧会拒录，保留原设置。旧记录若已合并为单侧键，无法推断原来的手势。macOS 保留对双侧键的独立识别。
- Windows 的复制、粘贴及模拟打字带有本进程的输入标记。钩子只放行带匹配标记的注入事件，其他工具的模拟按键仍进入正常匹配。菜单遮蔽键继续单独处理。
- 触发时机不变。录制时先按 F8 再补 Ctrl 可以录为 Ctrl+F8。实际使用时先按住 Ctrl，按下 F8 立即触发，松开主键仍按原有手势规则处理。

本轮在 macOS 运行本机测试并交叉编译 Windows 测试目标。另在内存中回放 Windows 双侧修饰键、Ctrl+F8 及附带不同来源标记的 Ctrl+C/V。回放验证了键盘事件送达后的判断。Windows 实际钩子、目标应用收取剪贴板内容以及实体键盘操作仍需真机验证。

## 微软资料

- [RegisterHotKey 的成功条件和 F12 说明](https://learn.microsoft.com/en-us/windows/win32/api/winuser/nf-winuser-registerhotkey)
- [Windows 快捷键，包括输入语言、窗口与编辑操作](https://support.microsoft.com/en-us/accessibility/windows/keyboard-shortcuts-in-windows)
- [微软简体中文输入法，包括 Shift、Shift+Space、Ctrl+句点](https://support.microsoft.com/en-us/windows/hardware/input-devices/microsoft-simplified-chinese-ime)
