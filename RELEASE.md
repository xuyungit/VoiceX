# VoiceX 原生桌面版打包与发布

## 测试安装包

在对应平台的仓库根目录运行以下命令。环境准备见[开发说明](docs/development.md)。

```sh
cargo xtask check
cargo xtask integration
cargo xtask package
cargo xtask verify target/package/test
```

- 输出默认位于仓库根目录的 `target/package/test`。使用 `CARGO_TARGET_DIR` 时相应调整路径。下一次成功打包会替换该目录。
- Mac 默认只为本机架构生成 DMG、更新用的 `.app.tar.gz` 和签名，沿用本地代码签名证书。Windows x64 原生生成 NSIS 安装包和更新签名。两个平台都包含推理运行库和小型 VAD 文件。语音识别模型由用户另行下载。安装包和更新包均不含 [`voicex-tts` 命令行工具](README.md#命令行导出-mp3)，应用内朗读功能不受影响。
- 本机架构的打包过程用临时数据库检查应用，Mac 会解开更新包并复验代码签名，Windows 会使用 `/VERIFYONLY` 在临时目录解包。测试更新使用一次性密钥、`test.pub` 和无效下载域名。测试包不启用自动更新。**实际安装或启动该应用会使用正式目录和数据**，请单独安排安装验证。
- GitHub Actions 的 `windows-release` 支持手动测试。选择含新版工作流的分支，`tag` 填同一分支或提交，保持 `upload_to_release=false`。测试任务只读仓库，产物保留三天。

### 在 Apple Silicon 上验证两种 Mac 包

按[开发说明](docs/development.md#platform-prerequisites)准备 Intel 编译目标，不需要 Rosetta。日常开发和普通测试包仍只编译本机架构。

```sh
cargo xtask package --with-intel
cargo xtask verify target/package/test-macos
```

两套包在独立目录构建，全部成功后才替换 `test-macos`。主程序和动态库按架构核对，并检查代码签名、DMG、解包后的应用及两份更新签名。Apple Silicon 会运行应用自检。交叉编译的 Intel 包在本机只做静态检查。

首次发布前，建议请 Intel Mac 用户用同一个测试包验证启动、权限、录音、听写注入和本地 Q4 识别。只检查运行库、VAD 加载及临时数据库时可运行 `/Applications/VoiceX.app/Contents/MacOS/VoiceX --check-package`。验证完整的 Intel 自动升级需要两个不同版本的正式签名包。

## 正式发布

1. 确定版本时更新 `crates/voicex-gpui/Cargo.toml` 的版本及根目录的 `Cargo.lock`、CHANGELOG 和需要调整的用户文档。日常开发沿用版本号，以提交号区分构建。完成检查与两端测试，确认旧版升级兼容性。
2. 保留原 Mac 的 `VoiceX Local Code Signing` 证书和更新密钥。更新私钥与密码来自 `~/.tauri/voicex-updater.key`、`~/.tauri/voicex-updater.password` 或环境变量 `TAURI_SIGNING_PRIVATE_KEY`、`TAURI_SIGNING_PRIVATE_KEY_PASSWORD`。GitHub 使用同名 secrets。只提交公钥 `assets/updater.pub`。本地签名不包含 Apple 公证，Windows 的更新签名也不等同于 Authenticode。
3. 在准备好的 `main` 提交上创建并推送 `vX.Y.Z` 标签。保持已跟踪文件干净，确认 GitHub CLI 已登录。更新说明使用 `## 中文` 和 `## English` 两个二级标题，分别写完整的用户可见变化。发布工具在打包前用「关于」页的解析器检查两段内容。GitHub Release 正文和 `latest.json` 的 `notes` 使用同一份文件。在 Apple Silicon 上用该提交创建草稿。默认同时发布两个 Mac 版本，两份应用使用同一本地证书，更新归档各自签名并共用一份清单。

   ```sh
   cargo xtask publish vX.Y.Z --notes-file /path/to/notes.md
   ```

   若 Intel 构建失败，命令会报错并停止上传。确需单独发布 Apple Silicon 和 Windows 时，在命令末尾加 `--skip-intel`，本次 Intel 客户端会等待后续可用版本。已有草稿若包含 Intel 文件，先核对并移除旧的 Intel 产物，避免混发。

4. 用 `cargo xtask verify target/package/vX.Y.Z --official` 复验正式更新签名。核对草稿中 `_aarch64` 和 `_x86_64` 两套 DMG、更新包、签名及 `latest.json`。确认发布后运行 `gh release edit vX.Y.Z --draft=false --latest`。也可在创建时显式传入 `--publish` 直接发布。
5. 发布事件触发 Windows CI。它验证标签属于主分支，再执行 `cargo xtask upload-windows vX.Y.Z`，把安装包、签名和 Windows 清单项加入同一 Release。需要重试时选正式标签并显式启用 `upload_to_release`。
6. 同一发布事件独立触发 [mac-intel-check](.github/workflows/mac-intel-check.yml)。有 Intel 归档时，Intel runner 只读下载已发布的更新包、签名和清单，核验后执行 `--check-package`。它不持有签名密钥，不写 Release。检查发生在发布后，不能替代首次真机验收。
7. 核对 GitHub 和 [更新镜像](https://dl.wddgxs.com/latest.json) 的版本、下载地址和签名。Windows 工作流完成前，清单暂时只有 Mac 条目。完成后，确认 `darwin-aarch64`、`darwin-x86_64`、`windows-x86_64` 及对应的 `-app` 或 `-nsis` 别名各自指向正确的包。镜像按原有定时任务同步。检查镜像的 `latest.json` 和 `releases.json` 都包含两种语言，在上一正式版的「关于」页分别核对中英文更新说明并验证升级。
