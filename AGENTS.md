# AGENTS.md

## 项目定位

跨平台桌面**视频水印**软件，v1.0.0 起为 **Rust 重写版**。一个引擎三种入口：图形界面（egui）、终端界面（ratatui TUI）、命令行。核心卖点：内置静态 ffmpeg、单文件分发、零运行时依赖；有 GPU 时自动使用硬件编解码。

- 用户主要面向中文，沟通与文档用**简体中文**；标识符/文件名用英文。
- 0.x Python 实现归档在 **`old` 分支**（v0.5.7，Unlicense），只读，不再修改。
- 重写计划与里程碑：`docs/REWRITE_PLAN.md`；协作规范：`CONTRIBUTING.md`。

## 当前状态（随里程碑更新）

- M0 ✅ 工程骨架、GPL-3.0-or-later、规范与 CI。
- M1 ✅ 内置 ffmpeg（BtbN GPL 静态 8.1.4，DEFLATE 压缩后由独立
  `vw-ffmpeg-data` crate 承载）、ffbin 解析、
  probe、rawvideo 帧管道、音频合并、取消、Windows 控制台附加、真实
  `--selftest`；详见 `docs/FFMPEG.md`。
- M2 ✅ 配置兼容（旧 JSON 直接加载）、字体解析、文字/图片单元格、平铺、
  7 种轨迹、逐帧合成、预览帧与轨迹图；像素/质心/端到端测试通过。
- M3 ✅ CLI 全参数（`--set`/`--print-config`/退出码对齐旧版）、缩放、
  有界队列并行帧流水线（串并输出逐字节一致）；CLI 集成用例通过。
- M4 ✅ 硬件编解码：编码器注册表（NVENC/QSV/AMF/D3D12VA/MF）、
  `-encoders` 名单过滤 + 短样片实测探测（按 ffmpeg 指纹缓存）、CRF/预设
  参数映射、`auto` 回退与显式指定不可用报错；本机 NVENC 实测通过，真实
  GPU 用例由 `VW_TEST_GPU=1` 门控。
- M5 ✅ 批量：目录扫描 / `原名_水印.ext` 规划、线程池有界提交
  （0=自动、≤16）、双层进度（文件级 + 帧级）、取消立即生效；串/并输出
  解码内容一致（测试固定编码器 threads=1 保证可复现；生产默认 auto，压缩码流可能偶有差异），取消无残留。
- M6 ✅ TUI（ratatui 0.29）：表单全字段 + 校验、JSON 预览、帧/轨迹预览、
  导出（进度/取消）、批量（双层进度/取消）、硬件检测、配置保存加载；22 个
  TestBackend 用例覆盖全流程，真实伪终端冒烟通过；Windows 实机验收后修复了
  粘贴丢字、多行文字、退出光标错位与鼠标滚轮。
- M7 ✅ GUI（eframe 0.32）：设置持久化（ffmpeg 来源 / 最近目录 / 窗口大小）、
  主窗参数面板 + 预览纹理、导出进度 / 取消、批量窗口、硬件检测；复用 TUI 的
  `FormState` 与 M5 的 `batch`；11 个 headless GUI 用例 + Xvfb 软件 GL 实测渲染。
  Windows 实机验收后补上运行时窗口/任务栏图标（eframe 默认 "e"）。
- M8 ✅ 双平台打包与自动 Release：`.github/workflows/release.yml`（tag `v*` 触发，
  `workflow_dispatch` 仅验证构建）；Linux `tar.gz` + AppImage（appimagetool 1.9.1 +
  type2-runtime 20251108 固定并校验 sha256）、Windows 单文件主程序（`winresource`
  编入图标/版本信息）；发布说明由 git-cliff 生成并附 `SHA256SUMS.txt`。README 改为
  用户向，新增 `docs/RELEASE.md`。V1.0.0 发布后 `main` 不再提交。
- v1.0.1/v1.0.2 ✅ 补丁版：版本测试读取 `CARGO_PKG_VERSION`、发布脚本改版本后复测、
  批量等价用例固定编码器线程数（消除 Windows CI 偶发差异）。
- v1.1.0 ✅ 去掉 Windows TUI 垫片，主程序改控制台子系统（GUI 模式 `FreeConsole`），
  Windows 只发单文件主程序。
- v1.1.1 ✅ 修 TUI 预览布局：帧与轨迹同屏时按可用高度分配，渲染时再缩放
  （此前 F5 在低矮终端上只剩轨迹）；README 删除控制台子系统说明；文档去掉
  `rewrite` 分支描述。

## 环境与工具链

- WSL2 Ubuntu；Rust stable 1.98（`cargo`/`rustfmt`/`clippy` 已装）。
- 唯一构建方式：`cargo`（不要引入 Python 依赖；仓库中的 `.venv/` 是旧版遗留，仅可作一次性工具使用，不得进入提交）。
- 网络可用；GitHub 通过 `ssh.github.com:443`，非交互命令需
  `SSH_AUTH_SOCK=/run/user/1000/openssh_agent`。
- 提交/tag 全部签名（GPG 主键 `D2E7DBACB6E233780954B2DEF09BEB5215872019`，已配置 `commit.gpgsign`/`tag.gpgsign`）；提交邮箱必须是
  `63698328+illagerCPR@users.noreply.github.com`。

构建前先准备内置 ffmpeg（首次约 60MB 下载，之后跳过；Windows 约 200MB）：

```bash
scripts/fetch-ffmpeg.sh
```

常用命令：

```bash
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace --all-targets
cargo build --release
# 打包与产物自检（Linux）
scripts/package-linux.sh
./dist/VideoWatermark-linux-x86_64.AppImage --selftest
```

## 目录结构

```
crates/
├─ vw-core/      # 引擎：config/trajectory/render/compositor/ffbin/encoder/hwaccel/batch/preview
├─ vw-ffmpeg-data/ # 内嵌 ffmpeg 的压缩字节（构建期生成，release 不优化）
├─ vw/           # 主程序：GUI/TUI/CLI/selftest/Windows 控制台释放（bin: video-watermark）
assets/          # 图标、GUI 中文字体子集
scripts/         # fetch-ffmpeg.sh / release.sh / check-commits.sh / package-linux.sh / build-appimage.sh
docs/            # 开发者文档（REWRITE_PLAN、FFMPEG、RELEASE 等）
```

## 协作约定

1. **分步执行**：用户偏好"开始/继续"驱动的里程碑式推进；每个里程碑结束停下汇报，等确认。
2. 对 Git 追踪文件的变更要提交并推送（除非用户明确说不要）。提交信息遵循 Conventional Commits（见 `CONTRIBUTING.md`）。
3. **发布不变量**：`main` 的最终提交必须对应最新 tag；发布后不再提交 `main`；已推送 tag 不可移动，需修就发下一个 patch。
4. README 面向用户，不得掺入开发者细节；开发者内容放 `docs/`。
5. 不引入遥测、联网更新、运行时下载依赖；不新增 GPL 不兼容的依赖。
6. 涉及 GUI 的实机验证需要用户配合时，先说明步骤再请用户操作。

## 已知陷阱

- **`old` 分支推送会被 GH007 拦截**：历史提交作者是 `bgbgztmb@outlook.com`（GitHub 隐私保护会拒绝新 ref 的推送）。该分支已用 GitHub API 直接建 ref（提交对象本就在仓库中），**不要再尝试 `git push origin old`**；也不要为了绕过而改写历史。
- **Windows 主程序是控制台子系统**：cmd / PowerShell 会等它退出，TUI 因此能独占键盘（不需要启动器垫片）。代价是双击 GUI 会闪过一下控制台窗口——无参数模式下 `main` 先调 `FreeConsole` 关掉它（`console.rs::detach_for_gui`，仅在控制台为本进程独占时释放，从终端启动不影响 shell）。
- **子进程不得裸用 `Command`**：统一走 `subproc` 封装，Windows 下加 `CREATE_NO_WINDOW`，否则 GUI 会闪命令窗。
- **测试确定性**：像素/编码测试固定 `hw_encoder=none`、`hw_decode=false`；GPU 测试用环境变量门控。
- **ffmpeg 内嵌**：构建时下载固定版本并校验 sha256，运行时解包到缓存目录；不要在运行时联网下载。
- **egui 中文字体**：GUI 必须自带 OFL 中文字体子集或在启动时从系统字体加载，否则界面中文显示为方块。
- **ratatui 锁 0.29**：0.30 要求 rustc 1.88，超出 workspace `rust-version = 1.85`；升级 MSRV 时再一并升。TUI 测试用 `TestBackend`，不要依赖真实终端。
- **eframe 锁 0.32**：0.38 要求 rustc 1.95；GUI 测试用 `egui::Context::run`（不需要窗口）。Linux GUI 需要 OpenGL/EGL，本机 WSLg 的 EGL 初始化会失败，验证用 `Xvfb` + `LIBGL_ALWAYS_SOFTWARE=1`。
- **appimagetool 1.9.1 不内嵌 runtime**：内建下载器在本机会失败，必须预下载 type2-runtime
  20251108 并用 `--runtime-file` 传入；两者都用 sha256 固定（`scripts/build-appimage.sh`）。
  CI / 容器无 FUSE，运行 AppImage 用 `APPIMAGE_EXTRACT_AND_RUN=1`。
- **Windows 资源**：`crates/vw/build.rs` 用 `winresource` 编入 `assets/icon.ico` 与
  VERSIONINFO，只在 Windows 目标执行；版本信息字符串保持 ASCII，避免 rc.exe 编码问题。
- **TUI 终端状态**：开启 bracketed paste / 鼠标捕获后必须在正常退出与 panic 钩子里
  成对关闭；退出时**不要** `MoveTo(0,0)`（会把光标挪离 shell 提示符，输入错位）。
- **TUI 事件循环**：先 drain 已到达事件再绘制（20fps 节流）；一次只读一个事件会在
  长路径粘贴时丢字（尤其 oh-my-posh 等渲染较慢的提示符）。
- **TUI 预览布局**：`PreviewState` 存原始 RGBA，渲染时才按当前区域 `preview::half_blocks`
  缩放。不要在图与轨迹同屏时给某一块固定行数——终端只有 24~30 行时会把另一块挤成 0 行
  （v1.1.0 的 F5 "只显示轨迹" 就是这么来的）。
- **帧率字段**：`ProcessStats.fps` 是视频帧率；处理速度用 `processing_fps()`。
  批量统计看 `BatchSummary.frames/elapsed`。
- **GUI 窗口图标**：eframe 默认图标是 "e"；窗口/任务栏需
  `ViewportBuilder::with_icon`（exe 文件图标由 winresource 提供，两回事）。
- **发布产物命名**：Windows 只有单文件 `VideoWatermark-windows-x86_64.exe`（无独立 TUI 垫片）；发布工作流会
  校验 tag 与 `Cargo.toml` 版本一致，`workflow_dispatch` 不创建 Release。

## 验证要求

- 改动核心渲染/编码后：先跑单元测试，再跑端到端（生成样片 → 加水印 → probe/像素断言 → 音轨断言）。
- 交付前：`fmt` + `clippy -D warnings` + 全量测试；涉及打包时跑 `--selftest`。
- 发布前：本地跑 `scripts/package-linux.sh`，对 tar.gz 解包产物与 AppImage 各跑一次
  `--selftest`；再用 `workflow_dispatch` 验证双平台构建（Windows 产物需人工验收）。
- 功能变更必须同步 README（用户可见部分）与必要的 `docs/`。
