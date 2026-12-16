# 朗读功能回归测试指南

## GPUI 原生客户端

在仓库根目录运行 `cargo xtask test`。只排查朗读问题时，可先分别检查共享朗读逻辑和 GPUI 朗读状态。

```sh
cargo test --locked -p voicex-desktop --lib tts::
cargo test --locked -p voicex-gpui --bin voicex-gpui --features settings-ui-tests reading::
```

涉及本地模拟服务或系统剪贴板时，按[开发指南](development.md#validation)另跑 `cargo xtask integration`。热键、取词、实际出声和 HUD 显示需要在目标平台实测。用 `cargo xtask lab` 隔离数据，检查普通、翻译、概要朗读和中途停止，记录平台及未测项。

## macOS 专项验证

在安装了系统音色的 Mac 上，用独立进程验证静音朗读、取消、重启和两次字幕回调。该用例不改变系统音量。

```sh
cargo test --locked -p voicex-gpui --features reading-integration --test mac_reading
```

排查 Safari 取词时，在可独占前台的测试环境运行 `scripts/tts/marker_range_probe.sh`。它会打开临时页面并点击窗口，要求辅助功能和自动化权限。只检查选区读取。

## 真机验收

在 macOS 和 Windows 分别验证选区与剪贴板输入。记录系统、应用、音色和字幕设置。检查成对标点、长句换行、取消后再次朗读、失败后的 HUD 和下一次操作。实际听感、前台焦点、系统热键和远端桌面需要单独记录。

`scripts/tts/` 中的云端探测脚本读取本机配置并调用付费服务。只在明确需要时使用测试账号运行。
