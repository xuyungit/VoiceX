# Repository Guidelines

遵循[开发共识](docs/development-principles.md)。让同一规则只需改一处，性能优化优先关注高频操作和用户体验。新增复杂度要有明确收益。默认单测只保留快速、稳定、有长期价值的行为验证。

## 开发与验证

- 桌面端使用 Rust + GPUI。macOS 和 Windows 都在仓库根目录用 `cargo xtask`。命令由 [`.cargo/config.toml`](.cargo/config.toml) 定义，环境配置和排错见[开发指南](docs/development.md)。
- 日常开发直接修改源码，复用正在运行的 `cargo xtask dev` 自动编译和重启。先检查开发进程，已运行时不要重复启动或另行构建应用。界面和交互验证使用同一个开发版。
- 仅在用户明确要求隔离试用时才构建或启动 VoiceX Lab（包括 `cargo xtask lab --build-only`）。`cargo xtask dev` 和 `cargo xtask release` 都使用正式数据，可能触发自动同步和过期清理。
- 原生代码提交前运行 `cargo fmt --all -- --check`、`cargo xtask check` 和 `cargo xtask test`。Rust 单测放在所属 crate 的 `#[cfg(test)]` 模块。涉及本地 HTTP/WebSocket 服务、系统剪贴板或双设备同步时，按需另跑 `cargo xtask integration`。纯文档改动核对命令、链接和 `git diff --check`。
- 本机测试打包用 `cargo xtask package`。日常提交不递增版本号，正式发布见[发布指南](RELEASE.md)。
- 共享模型目录、提示词和识别规则在 `assets/config/`。修改后核对客户端和工具的读取路径。

## 工程约定

- 不要用“防御性 fallback”或临时兜底去掩盖问题。先找根因；出错时通常应优先保留可见性，而不是把失败静默吞掉。
- 新功能默认按跨平台处理，至少同时考虑 macOS 和 Windows，不要顺手做成只适配当前机器。
- 同一组 provider、模型选项或展示名如果会在多个页面/弹窗复用，必须抽成共享定义；不要产生重复代码。
- 需求还在讨论或尚未验证完成时，不要把方案写成“已经实现”。必须明确区分：`已完成`、`已实现但未验证`、`建议方案`、`待确认`。
- 涉及外部 ASR 服务不稳定的修复时，除了错误提示本身，还必须同时检查三件事：HUD 可见性、录音是否停止/释放设备、失败后是否还能继续切换 provider 或重试。
- 提交代码时不要把本地工作笔记或调试目录混进去，例如 `.local-notes/`、`.claude/`、以及其他仅本机使用的未跟踪文件。
- `docs/` 只放维护文档和参考资料。构建产物放在 Cargo 的 `target/` 下。
- 提交信息沿用 conventional commits，如 `feat:`、`fix:`、`chore:`。
