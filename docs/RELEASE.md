# 发布流程（维护者）

本文描述 v1.0.0 起的发布流水线：产物、CD 工作流、人工验收与发版步骤。面向用户的使用说明见 [README](../README.md)。

## 1. 产物

| 平台 | 文件 | 说明 |
|---|---|---|
| Windows x86_64 | `VideoWatermark-windows-x86_64.exe` | 主程序（GUI / CLI / 自检） |
| Windows x86_64 | `VideoWatermarkTUI-windows-x86_64.exe` | TUI 控制台垫片，与主程序同目录运行 |
| Linux x86_64 | `VideoWatermark-linux-x86_64.tar.gz` | 内含 `video-watermark`、`LICENSE`、`README.md`，解压即用 |
| Linux x86_64 | `VideoWatermark-linux-x86_64.AppImage` | 解压即用的单文件；桌面运行需要 FUSE（否则 `--appimage-extract-and-run`） |
| 全部 | `SHA256SUMS.txt` | 以上产物的 sha256 |

Linux 产物在 Ubuntu 22.04 上构建，glibc 下限 2.35。AppImage 由 `scripts/build-appimage.sh` 生成：AppDir 内含主程序、桌面文件、hicolor 图标与文档；打包工具固定为 **appimagetool 1.9.1**，AppImage runtime 固定为 **type2-runtime 20251108**（两者下载后都校验 sha256，见脚本顶部常量）。

## 2. 工作流

`.github/workflows/release.yml`：

- **触发**：推送 `v*` 标签；或手动 `workflow_dispatch`（只构建、自检、打包并上传为 Actions 产物，不创建 Release）。
- **build 矩阵**：`ubuntu-22.04`、`windows-latest`，各自执行：
  1. 校验 tag 与 `Cargo.toml` 的 `[workspace.package].version` 一致（tag 触发时）；
  2. `scripts/fetch-ffmpeg.sh --platform …` 下载并校验内置 FFmpeg；
  3. `cargo build --release --locked`；
  4. 打包自检 `--selftest`；
  5. Linux：`scripts/package-linux.sh` 生成 tar.gz + AppImage，并分别解包 / 提取运行再次自检；Windows：按发布名收集主程序与 TUI 垫片。
- **release 作业**（仅 tag 触发）：下载两个平台的产物 → `git-cliff --latest` 生成发布说明 → 生成 `SHA256SUMS.txt` → 创建 GitHub Release；已存在同名 Release 时（例如重跑）改为 `gh release upload --clobber` 补传。

发布说明由 Conventional Commits 经 `cliff.toml` 生成，与 `CHANGELOG.md` 同一套配置。

## 3. 发版步骤

硬性不变量：`main` 的最终提交就是最新 tag 指向的提交；已推送的 tag 不可移动，需修复时发下一个 patch 版本。

1. 在 `rewrite` 上完成开发，`fmt` / `clippy` / 全量测试通过，CI 全绿。
2. 手动触发一次 release 工作流（选择 `rewrite`），确认双平台 build 均成功，并下载 Windows 产物做人工验收（见第 4 节）。
3. 合并到 `main`（保留合并提交）：

   ```bash
   git switch main
   git merge --no-ff rewrite
   ```

4. 在 `main` 上运行发布脚本（要求工作区干净、已安装 git-cliff）：

   ```bash
   scripts/release.sh 1.0.0
   ```

   脚本会：跑 `cargo fmt --check` 与全量测试 → 改 `Cargo.toml` 版本 → `git-cliff` 更新 `CHANGELOG.md` → 提交 `chore(release): v1.0.0` → 创建**签名** tag → 推送 `main` 与 tag → 断言 `origin/main` 与 tag 指向同一提交。

5. 等待 tag 触发的 release 工作流完成。校验：

   ```bash
   git fetch origin --tags
   git describe --tags --exact-match HEAD   # 必须是 v1.0.0
   git rev-parse origin/main                # 必须等于 HEAD
   gh release view v1.0.0                   # 四个平台产物 + SHA256SUMS.txt
   ```

6. 发布后不再向 `main` 提交；需要修复时发下一个 patch 版本。

## 4. 人工验收清单

构建能通过自检，但 GUI / TUI 的真实交互仍需在目标系统上确认：

- Windows（10 / 11）：
  - 双击 `VideoWatermark-windows-x86_64.exe` 打开 GUI，检查中文显示、窗口/任务栏图标、未预览时也能看到「批量处理…」、预览、导出进度（含帧率）与取消；
  - 在 cmd / PowerShell 中运行 `VideoWatermarkTUI-windows-x86_64.exe`，确认 TUI 独占键盘、`Ctrl+Q` 正常退出；
  - TUI 里粘贴一条长路径（不丢字）、「文字内容」回车换行、鼠标滚轮与左键点击、退出后 shell 输入位置正常；
  - `VideoWatermark-windows-x86_64.exe --selftest` 返回 0。
- Linux：
  - tar.gz 解压后 GUI 能打开（有 OpenGL 的桌面），CLI 能导出；
  - AppImage `chmod +x` 后双击或命令行运行；无 FUSE 的环境加 `--appimage-extract-and-run`；
  - `./video-watermark --selftest` 返回 0。

任一平台有可用 GPU 时，额外确认 GUI「设置 → 检测硬件」或 `--hw-encoder auto` 的输出与本机设备一致。

## 5. 维护要点

- **升级 appimagetool / runtime**：修改 `scripts/build-appimage.sh` 中的 `APPIMAGETOOL_VERSION`、`APPIMAGETOOL_SHA256`、`RUNTIME_VERSION`、`RUNTIME_SHA256`（sha256 取自对应 GitHub Release 资产的 digest），本地跑一次 `scripts/package-linux.sh` 并运行产物自检后再提交。appimagetool 1.9.1 不再内嵌 runtime，必须显式传 `--runtime-file`。
- **重跑失败的发布工作流**：tag 不动，直接在 Actions 页面 Re-run；release 作业会补传（clobber）产物。若 tag 与 `Cargo.toml` 版本不一致，build 作业会在第一步失败。
- **Windows 文件图标 / 版本信息**：由 `crates/vw/build.rs` 在 Windows 目标上通过 `winresource` 编译 `assets/icon.ico` 与 VERSIONINFO；非 Windows 构建直接跳过。
- **AppImage 桌面文件**：`Exec=video-watermark`、`Icon=video-watermark`，图标同时放在 AppDir 根目录与 `usr/share/icons/hicolor/<size>/apps/`。修改图标时重新生成 `assets/icons/*.png`（由 `assets/icon.ico` 导出）。
- **发布后检查**：Release 资产齐全、`SHA256SUMS.txt` 与资产匹配、`git describe --tags --exact-match HEAD` 与 `origin/main` 一致。
