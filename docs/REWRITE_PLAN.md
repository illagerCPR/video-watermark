# v1.0.0 Rust 重写计划

> 状态：M1–M8 已完成（内置 ffmpeg/帧管道，配置兼容/字体/渲染/轨迹/合成/预览，CLI 全参数与并行流水线，硬件编解码，批量，TUI，GUI，双平台打包与自动 Release），v1.0.0 由 tag 触发自动 Release
> 旧实现：`old` 分支（v0.5.7，Python，Unlicense）  
> 开发分支：v1.0.0 期间为 `rewrite`（已并入 `main`，随后删除）；之后从 `main` 切 `fix/*`、`feat/*`，合回 `main` 即发版

## 1. 目标与约束

- 用非 Python 语言重写整个程序，**功能不变**：GUI / TUI / CLI 三入口、全部水印与编码能力、批量、预览、硬件加速、自检。
- 保留 GitHub Actions 的 tag 触发自动构建与 Release。
- 引入自动更新日志（Conventional Commits + git-cliff + Keep a Changelog）。
- 版本 **1.0.0**；新许可 **GPL-3.0-or-later**；`old` 分支（0.x）保持 Unlicense 不变。
- **发布不变量**：`main` 的最终提交必须就是最新 tag 指向的提交；发布后不再向 `main` 提交，若需修复则发下一个 patch 版本。

## 2. 已确认的技术决策

| 决策项 | 选择 |
|---|---|
| 语言 | **Rust**（2024 edition） |
| 入口范围 | **GUI + TUI + CLI 全保留** |
| GUI 框架 | **egui/eframe**（MIT/Apache，与 GPL-3.0-or-later 无摩擦；需 OpenGL） |
| ffmpeg | **内嵌** BtbN GPL 静态构建（8.1.4 / `autobuild-2026-12-06-12-40`），详见 `docs/FFMPEG.md` |
| 分支 | 短期 `fix/*` / `feat/*`，合回 `main` 后发版（v1.0.0 的 `rewrite` 已删除） |
| Linux 产物 | `tar.gz` + `AppImage` |
| 预发布 | 不先发 rc；用 `workflow_dispatch` 验证构建 |
| 旧 GUI 设置 | 不做 QSettings 迁移，文档说明 |

## 3. 技术栈

| 能力 | 选型 | 旧实现 |
|---|---|---|
| CLI | clap 4（derive） | argparse |
| 配置 | serde/serde_json + 宽松兼容解析 | dataclass + json |
| TUI | ratatui + crossterm + tui-input + tui-textarea | Textual |
| GUI | eframe/egui + egui_extras；Windows 原生 `rfd`，Linux 内置文件浏览器 | PySide6 |
| 图像解码/缩放 | `image`（Lanczos3） | Pillow |
| 栅格化（描边/旋转/圆角/alpha） | `tiny-skia` | Pillow |
| 字体 | `fontdb`（递归系统字体）+ `ab_glyph` 轮廓 | PIL ImageFont |
| 视频 I/O | 子进程 ffmpeg（rawvideo rgb24 stdin/stdout） | imageio-ffmpeg |
| ffmpeg 二进制 | 构建期下载 + sha256 校验 + `include_bytes!` 内嵌，运行时解包 | imageio-ffmpeg 自带 |
| 并发 | std threads + crossbeam-channel + rayon | threading/queue/进程池 |
| 设置/缓存 | `directories` + JSON（原子写） | QSettings / APPDATA |
| Windows 控制台 | `windows-sys`（FreeConsole 等） | ctypes |
| 变更日志 | git-cliff | 手写 |

许可证核对：以上依赖均为 MIT/Apache/BSD/MPL；内嵌 ffmpeg 采用 GPL 构建，与本项目 GPL-3.0-or-later 兼容。

## 4. 工程结构

```
crates/
├─ vw-core/      # 引擎：config/trajectory/render/compositor/ffbin/encoder/hwaccel/batch/preview
├─ vw/           # 主程序：GUI / TUI / CLI / selftest / Windows 控制台释放
assets/          # 图标、GUI 中文字体子集
scripts/         # fetch-ffmpeg.sh / release.sh / check-commits.sh / build-appimage.sh
docs/            # 架构、发布等开发者文档
```

## 5. 兼容契约

**保持不变**

- 配置 JSON 字段名与语义（旧配置可直接加载）；
- CLI 参数、`--set k=v`、`--print-config`、`--tui`、`--selftest`、退出码；
- 产物文件名：`VideoWatermark-windows-x86_64.exe`、`VideoWatermark-linux-x86_64.tar.gz`/`.AppImage`；
- 环境变量 `VIDEO_WATERMARK_FFMPEG`、`VIDEO_WATERMARK_FFBIN_DEBUG`、`VIDEO_WATERMARK_TUI_DEBUG`；
- 硬件探测缓存路径与键格式、批量命名 `原名_水印.ext`、全部默认参数。

**允许差异**

- 字体度量/抗锯齿/旋转滤波不同：新旧输出不做逐字节比对，测试改用属性断言（水印信号、轨迹质心、音轨存在）；
- GUI 观感为 egui 风格；QSettings 换为 JSON 设置文件；`IMAGEIO_FFMPEG_EXE` 仅作兜底读取。

## 6. 里程碑

| 阶段 | 内容 | 验收 | 状态 |
|---|---|---|---|
| M0 | 分支归档、GPL LICENSE、Cargo 工作区、规范与 CI 骨架 | `cargo build` 通过；`old` 分支可检出旧版 | ✅ |
| M1 | 内嵌 ffmpeg、解析层、probe、帧管道、音频合并、取消、自检 | 样片可完整编码且保留音频 | ✅ |
| M2 | 配置兼容、字体、文字/图片渲染、平铺、7 轨迹、合成、预览 | 像素/质心/轨迹测试通过 | ✅ |
| M3 | CLI 全参数、并行流水线 | 旧 CLI 用例通过；串并字节一致 | ✅ |
| M4 | 硬件编解码探测与参数映射 | 本机 NVENC 实测；无 GPU 回退 | ✅ |
| M5 | 批量（线程池、双级进度、取消） | 串/并/取消端到端 | ✅ |
| M6 | TUI（表单/预览/导出/批量/检测） | TestBackend 全流程 + Windows 实机 | ✅ |
| M7 | GUI（主窗/预览/进度/批量/设置） | headless 逻辑测试 + 实机验收 | ✅ |
| M8 | 双平台打包、AppImage、自动 Release、文档 | CI 绿；`v1.0.0` 发布且 HEAD==tag | ✅ |

## 6.1 M1 落地要点

- `vw-core::ffbin`：显式/`IMAGEIO_FFMPEG_EXE`/自动三级解析；内置二进制经
  DEFLATE 压缩后放入独立 `vw-ffmpeg-data` crate（Linux 168MB → 约 69MB；
  release 关闭该 crate 优化后 rustc 峰值约 0.42GB，避免 release OOM），
  首启解包到 `directories` 缓存（流式解压 + 临时文件 + 原子 rename +
  sha256 校验 + 旧缓存清理）。
- `vw-core::subproc`：所有 ffmpeg 调用统一入口，Windows 加
  `CREATE_NO_WINDOW`；`CancelToken` 用 `AtomicBool` 并在取消时直接终止
  子进程。
- `vw-core::probe`：手写解析 `ffmpeg -i` 的 stderr，规则与 0.x 一致。
- `vw-core::encoder`：rawvideo rgb24 读写、`-hwaccel auto` 首帧失败回退
  软解、音频 copy → AAC 回退、进度回调、取消后先关闭 writer 再删临时文件。
- `vw`：Windows 控制台子系统；GUI 模式 `FreeConsole` 释放控制台（双击仅闪一下），
  真实 `--selftest`
  （内置 ffmpeg 可运行 → lavfi 0.5s 样片 → 编码 → 输出 >1000 字节且保留音轨）。

## 6.2 M2 落地要点

- `vw-core::config`：`WatermarkConfig` 字段名/默认值/语义与 0.x `models.py` 一致；
  手写宽松解析（未知字段忽略、缺失取默认、字符串布尔/数字、颜色 list→array、
  字号/间距至少 1、透明度夹到 0~255）。`motion_opacity` 与旧版一样**不参与渲染**
  （旧版移动单元格实际用 `text_opacity` / `img_opacity`），保留字段仅为配置兼容。
- `vw-core::trajectory`：7 种轨迹公式逐行移植（三角波、李萨如 8 字/∞、正弦），
  8 秒基础周期、`speed` 倍率、8px 边界留白、未知轨迹回退水平往返。
- `vw-core::font`：`fontdb` 递归扫描系统字体 + 文件名索引 + 家族名查询；保留
  旧版中文显示名别名表；默认字体优先中文字体，其次通用无衬线，仍无则报错
  （不再有 Pillow 内置位图字体兜底）。`ab_glyph` 读轮廓，按 `units_per_em`
  换算像素，等价 Pillow 的 em 字号。
- `vw-core::render`：`tiny-skia` 栅格化。文字按字形轮廓填充 + 居中描边（宽度
  取两倍以匹配 Pillow 的向外扩张）；图片 Lanczos3 缩放 + 解析式圆角 + 预乘
  alpha；旋转采用双三次重采样，正角逆时针（同 Pillow）。输出预乘 RGBA。
- `vw-core::compositor`：平铺瓦片一次合成 / 移动单元格按轨迹定位（`motion_rotate`
  逐帧旋转），`start_sec`/`end_sec` 门控；`blend_pixmap` 用预乘 alpha 直接叠加到
  rgb24；`WatermarkFilter` 实现 `FrameFilter`，可直接接入 `encoder::process`。
- `vw-core::preview`：`RawFrameReader::open_for` 解码指定时刻帧，叠加后 Lanczos
  缩放；`sketch_trajectory` 画轨迹线/起终点/起始框/图例，输出非预乘 RGBA。
- 验证：71 个库单测（配置兼容、轨迹边界与端点、渲染像素、合成质心/时间范围、
  轨迹图）+ 3 个端到端测试（水印经完整编码后仍可见且保留音轨、预览缩放、越界帧）。
  同参数与旧 Pillow 实现对照：墨迹包围盒一致，像素级 IoU 0.6~0.8（字体 hinting、
  缩放滤波差异，符合第 5 节"允许差异"）。

## 6.3 M3 落地要点

- `vw-core::config::set_field`：`--set k=v` 按旧版 `_coerce` 规则转换——字符串布尔
  白名单（其余为 false）、整数不接受小数、颜色 `r,g,b`、字号/间距至少 1、
  透明度夹到 0~255；未知字段报错。`end_sec=none/null` 为额外扩展。
- `vw-core::encoder`：`EncodeSettings` 增加 `scale` 与 `parallel`；`output_size`
  用银行家舍入（同 Python `round`）后再对齐偶数；`FrameFilter::apply` 改为
  `&self` 并要求 `Send + Sync`，供多 worker 共享。
- 并行流水线：主线程读帧 → `N` 个 worker 并行合成 → 写线程按帧序号保序编码；
  `crossbeam-channel` 有界队列（`workers * 2`）做背压，进度在写线程单调推进；
  取消优先返回已完成帧数（取消会终止子进程，写线程错误只是副作用）。写线程
  按值持有接收端、主线程显式丢弃原始接收端，确保取消/出错时 worker 与生产者
  不会阻塞在 `send`/`recv` 上（Windows CI 实测的 scope 收尾死锁即源于此）。
  `--parallel 0` 自动（2~4 个 worker，按 CPU）、`1` 串行、`N` 指定。
- `crates/vw/src/cli.rs`：完整复刻旧 CLI 参数（input/output/tui/config/mode/kind/
  text/image/angle/trajectory/set/crf/preset/scale/hw-encoder/hw-codec/
  no-hw-decode/parallel/ffmpeg/print-config/selftest）。`--ffmpeg` 先写
  `VIDEO_WATERMARK_FFMPEG`；输出 `ffmpeg: … [来源]`、输入信息、`\r` 进度行与
  `完成: … (编码器: libx264)`；配置错误退出 1、用法错误退出 2。
- 验证：74 个库单测 + 5 个 CLI 单测 + 9 个 CLI 集成用例 + M1/M2 端到端；
  覆盖默认值/覆盖优先级、`--set` 合法性、退出码、缩放、选音轨，以及
  「平铺文字」和「缩放+移动图片+自转」两条路径的串并输出**逐字节一致**。
- 阶段性差异（后续里程碑补齐）：`--tui` 提示 M6；显式 `--hw-encoder
  nvenc/qsv/amf/d3d12va/mf` 提示 M4（`auto/none` 走 CPU）；无参数时打印帮助，
  GUI 在 M7 落地。

## 6.4 M4 落地要点

- `vw-core::hwaccel`：移植 0.x `app/core/hwaccel.py`。
  - 注册表 `nvenc / qsv / amf / d3d12va / mf`（各自支持的视频编码）；
    `auto` 优先级 NVENC > QSV > AMF > D3D12VA > MF。
  - `detect_encoders`：先解析 `ffmpeg -encoders` 过滤未编译的候选，再对每个
    候选跑一次 0.4 秒、320x240 的实测编码（驱动/设备真的可用才算）；结果按
    ffmpeg 二进制指纹（路径 + 大小 + 修改时间）缓存在
    `config_dir/hw_encoders.json`（原子写、空结果不落盘，避免瞬时失败被
    永久记住），进程内再加一层互斥缓存供并行批量复用。
  - `resolve_encode`：CRF/预设到各编码器参数的映射（NVENC `-rc constqp -qp`
    + p1~p7；QSV `-global_quality`；AMF `-rc cqp -qp_i/-qp_p`；D3D12VA
    `-rc vbr -qp`；MF 按 CRF 估算码率）。`auto` 无可用硬件回退 libx264；
    显式指定不可用则报错并列出当前可用项（**不静默回退**）；`none` 不探测。
  - `build_decode_input_params`：`-hwaccel auto`（首帧失败仍回退软解）。
- `vw-core::encoder`：`EncodeSettings` 增加 `hw_encoder` / `hw_codec`；写帧
  子进程的 `-c:v` 与质量参数由解析结果注入（libx264 参数与旧版逐字一致），
  `ProcessStats.codec` 返回真实编码器名。
- `crates/vw/src/cli.rs`：显式硬件参数不再提示"未实现"，直接交给引擎；失败
  退出码 1 并打印探测详情。`--selftest` 固定 `hw_encoder=none`，保证无 GPU
  机器上结果一致。
- 验证：87 个库单测（含参数映射、auto 回退、预设/CRF 边界、缓存往返与
  解码器摘要）+ M1/M2/M3 端到端。本机 RTX 4050（WSL2）实测 `h264_nvenc` /
  `hevc_nvenc` 编码、`auto` 选中 NVENC、`-hwaccel auto` 全链路成功且保留
  音轨；QSV（无设备）与 `d3d12va + h264`（不支持该编码）均报错且不产生输出
  文件。真实 GPU 用例由 `VW_TEST_GPU=1` 门控，CI 只跑无 GPU 路径。

## 6.5 M5 落地要点

- `vw-core::batch`：`scan_videos`（路径是文件直接用；是目录则递归扫描 9 种
  视频扩展名并按完整路径字符串排序）、`plan_jobs`（`原名_水印.扩展名`，
  扩展名前导点自动去掉）、`run_batch`。
- 并行模型：线程 + 有界提交（在途任务 ≤ 并发数；0 = 自动 `min(4, CPU)`，
  上限 16），每个任务独立探测尺寸、构建水印、调用 `encoder::process`
  （单文件内部仍走帧流水线）；串行与并行输出**解码内容一致**——测试固定编码器 `threads=1` 时解码后的
  rgb24 画面与音频 PCM 逐字节相同、探测信息一致（生产默认 auto 线程，压缩码流
  可能偶有字节差异；单文件的整文件逐字节一致性已由 M3 用例覆盖）。
- 双层进度：`frame_cb(文件序号, 已完成帧, 总帧数)` + `file_cb(&FileFinished)`
  （完成/失败文案与旧版一致：`完成：x（codec）` / `失败：x —— 原因`）；
  被取消的文件不回调。
- 取消：串行与并行都**立即生效**——`CancelToken` 会跨线程终止各任务已登记
  的子进程，临时文件被清理、不产出半成品。旧版并行模式只能"停止提交 +
  等在途文件处理完"，Rust 版无此限制（M5 相对 0.x 的唯一行为增强，TUI/GUI
  在 M6/M7 按此写提示文案）。
- 失败处理：单个文件失败计入 `fail` 并继续处理其余文件；取消后未执行的文件
  不计 `ok`/`fail`，`BatchSummary.cancelled` 标记发生过取消。
- 验证：93 个库单测 + 5 个批量端到端（扫描排序、串行双层进度与音轨保留、
  串并解码内容一致、串/并取消无残留、失败计数）+ 既有 M1~M4 端到端。

## 6.6 M6 落地要点

- 依赖：`ratatui 0.29`（使用其 re-export 的 crossterm，不额外引入版本）。0.30
  要求 rustc 1.88，超出 workspace `rust-version = 1.85`，因此锁 0.29；将来
  升 MSRV 时可一并升级。
- 结构：`crates/vw/src/tui/`
  - `form`：36 个字段与 `WatermarkConfig` / 导出参数双向映射；校验文案对齐
    旧版（如 `「字号」需为整数，当前："abc"`），`fill_from_config` 全字段往返；
  - `input`：单行 / 多行输入框（插入、退格、左右 / Home / End、光标块、
    超宽围绕光标截断）；
  - `preview`：预览帧 → 终端半块像素（`▀`，上像素前景 / 下像素背景），
    按字符格等比缩放；
  - `app`：状态机 + 渲染。主表单（分区标题、焦点高亮、Tab / ↑↓ 切换、滚动
    跟随）、JSON 预览（F4）、预览帧 + 轨迹（F5）/ 轨迹示意（F6）、导出（F7，
    进度 / 取消 / 完成后 Enter 返回）、批量（F8，路径扫描、输出目录、格式、
    并行数、文件级 + 帧级进度、日志、取消）、硬件检测（F9）、配置保存 / 加载
    （Ctrl+S / Ctrl+L）。
- 后台任务：导出 / 预览 / 批量 / 硬件检测各自线程 + crossbeam 通道回传消息，
  UI 线程只做非阻塞 drain；导出与批量取消立即生效（复用 M5 的 `CancelToken`）。
- 终端：`--tui` 要求交互式终端（重定向 / 管道下明确报错退出 1）；进入备用屏 +
  原始模式并安装 panic 钩子恢复终端；`--tui --config x.json` 预载配置。
- 验证：93 个库单测 + 27 个 `vw` 单元测试（其中 22 个 TUI：表单渲染 / 导航、
  配置往返与保存加载、非法值提示、JSON 屏、预览、导出成功 / 取消、批量成功 /
  取消、硬件检测）+ 9 个 CLI 集成 + 既有 M1~M5 端到端；另用伪终端实测中文
  渲染与 Ctrl+Q 退出。
- Windows 实机：交互式终端验证需在 Windows 上人工执行（CI 只覆盖 TestBackend
  与非交互退出路径），留待 M8 打包前后确认。

## 6.7 M7 落地要点

- 依赖：`eframe 0.32`（0.38 需 rustc 1.95；0.32 是 MSRV 1.85 可用的最新稳定
  线），GUI 用其 re-export 的 egui；Windows 原生文件对话框用 `rfd 0.17`（仅
  Windows），其它平台用内置 `FilePicker`（逻辑与界面解耦，可 headless 测试）。
- 结构：`crates/vw/src/gui/`
  - `settings`：`gui.json`（平台配置目录）持久化 ffmpeg 来源（自动 / 内置 /
    自定义）、最近输出与批量目录、窗口大小；文件损坏回默认，自定义路径要求
    可执行。
  - `file_dialog`：`FilePicker` 状态机（目录优先排序、扩展名过滤、上一级、
    手填路径、打开 / 保存 / 目录三种模式）。
  - `app`：`GuiApp` 状态机 + egui 界面。左栏分区参数（视频文件、水印来源、
    文字 / 图片样式、模式与平铺 / 移动参数、时间范围、输出与编码）；右栏
    预览画布（egui 纹理）+ 进度 + 生成 / 批量；顶部 ffmpeg 状态与设置 / 检测
    按钮；底部状态栏；批量窗口（列表、输出目录、格式、并行数、双层进度、
    日志）；设置窗口（ffmpeg 来源 + 硬件检测结果）。
  - 复用：表单与校验直接复用 TUI 的 `FormState`，批量复用 M5 的
    `batch::run_batch`；导出 / 预览 / 批量 / 检测都在后台线程 + crossbeam
    通道回传，UI 非阻塞。
- 中文字体：启动时从系统字体（`fontdb`）取可用中文字体注入 egui，找不到时
  回退 egui 默认字体（可能缺字）。
- 验证：46 个 `vw` 单元测试（含 11 个 GUI headless：`egui::Context::run`
  驱动真实 UI、设置 / 批量 / 预览 / 导出 / 取消 / 检测、文件选择与字体安装）
  + 9 个 CLI 集成 + 93 库单测 + 既有 M1~M6 端到端；另在 Xvfb + 软件 GL
  （`LIBGL_ALWAYS_SOFTWARE=1`）下实测窗口渲染、中文显示与占位提示。
- Linux / WSL2 已知限制：GUI 需要 OpenGL/EGL。本机 WSLg 的 EGL 初始化失败
  （`egl: failed to create dri2 screen`），用 `Xvfb + 软件 GL` 验证；真实桌面
  （Windows / 带 GPU 的 Linux）留待 M8 打包前后人工确认。

## 6.8 M8 落地要点

- 发布工作流 `.github/workflows/release.yml`：`v*` tag 与 `workflow_dispatch` 双触发；
  矩阵 `ubuntu-22.04` / `windows-latest`，各自下载固定 ffmpeg、`cargo build --release
  --locked`、`--selftest`。tag 触发时先校验 tag 与 `Cargo.toml` 的
  `[workspace.package].version` 一致。
- Linux 打包：`scripts/package-linux.sh` 产出 `VideoWatermark-linux-x86_64.tar.gz`
  （内含 `video-watermark`、`LICENSE`、`README.md`）与 AppImage，并对两者分别再跑一次
  `--selftest`；Windows 按发布名收集主程序。
- AppImage：`scripts/build-appimage.sh` 生成 AppDir（主程序、AppRun、desktop 文件、
  hicolor 16~256 图标、文档）；appimagetool 固定 **1.9.1**、runtime 固定
  **type2-runtime 20251108**，两者下载后校验 sha256；无 FUSE 的环境用
  `APPIMAGE_EXTRACT_AND_RUN=1` 运行。
- Release 作业：汇总两平台产物 → `git cliff --latest` 生成发布说明 → 生成
  `SHA256SUMS.txt` → 创建 GitHub Release；已存在同名 Release 时改为 `--clobber`
  补传，便于失败后 Re-run。`workflow_dispatch` 只上传 Actions 产物，不创建 Release，
  用于发版前验证双平台产物。
- Windows：`crates/vw/build.rs` 用 `winresource` 把 `assets/icon.ico` 与 VERSIONINFO
  编入 exe（仅在 Windows 目标执行）；主程序是控制台子系统程序，TUI 可直接由
  cmd / PowerShell 启动并独占键盘，双击 GUI 闪过的控制台窗口由 `FreeConsole` 关闭。
- 文档：README 重写为用户向（下载/安装、三入口、参数、常见问题）；新增
  `docs/RELEASE.md`（产物、工作流、人工验收清单、appimagetool/runtime 升级方法）；
  CONTRIBUTING 的发布流程链接该文档。
- 验证：本地 `scripts/package-linux.sh` 产物通过解包自检与 AppImage 自检；
  `workflow_dispatch` 双平台构建绿；`v1.0.0` 发布后 `HEAD == v1.0.0` 且
  `origin/main` 指向同一提交，Release 含四类产物与 `SHA256SUMS.txt`。

## 6.9 v1.0.0 Windows 验收修复

Windows 实机验收（M8 打包产物）发现的问题与处理：

- **TUI 长路径输入丢字（oh-my-posh 环境更明显）**：原事件循环每 120ms 只读一个
  事件，粘贴时输入队列堆积被终端丢弃。改为"先 drain 已到达事件再绘制"、绘制
  20fps 节流，并开启 bracketed paste（整段路径由终端一次性送达）与鼠标捕获；
  失焦/退出时成对关闭。
- **TUI 文字水印不支持换行**：`Field::Text` 本就是多行输入框，但渲染只显示第一行。
  现在 `Enter` 换行、`↑↓` 在多行内移动光标（到边界再切换字段）、`Home/End`
  作用于当前行，表单按最多 4 行展开渲染。
- **TUI 退出后 shell 输入位置错乱**：退出恢复阶段原来执行 `MoveTo(0, 0)`，
  把光标挪离 shell 提示符位置；现已移除，并按"关鼠标 → 关括号粘贴 → 离开备用屏
  → 显示光标 → 重置颜色"的顺序恢复。
- **TUI 鼠标**：Windows 实测滚轮无反应。现主界面滚轮移动字段、JSON 屏滚动
  内容、批量列表移动选中项；另支持左键点击字段聚焦（下拉/复选框点击切换）、
  批量屏点击列表项与「开始 / 取消」。
- **处理帧速率**：`ProcessStats` 增加 `elapsed` 与 `processing_fps()`，批量
  `BatchSummary` 增加 `frames`/`elapsed` 与整批平均速率；CLI 进度与完成行、
  TUI 导出/批量、GUI 单文件/批量都显示 x 帧/秒（`ProcessStats.fps` 是视频帧率，
  两个概念分开）。
- **GUI 运行时图标**：exe 文件图标正常，但窗口/任务栏是 eframe 默认的 "e"。
  启动时用 `ViewportBuilder::with_icon` 加载内嵌 `assets/icon.png`。
- **GUI 批量处理按钮被挤出可视区**：没有预览时占位文本会撑满中央面板，把导出/
  批量按钮推到窗口外。给预览框同时设置 `set_min_size` 与 `set_max_size`，按钮
  始终可见（Xvfb 截图确认）。
- **并行批量帧率离谱（如 1226802 帧/秒）**：多个文件交错上报进度，按"索引变化
  就重置计时"会把起始时间刷新到最近一次事件。改为按文件索引记录首次进度时间，
  且至少累计 0.5s 才显示速率；界面同时标出当前文件序号。
- **已迁出（原已知限制）**：Windows 早期为 GUI 子系统程序，直接 `--tui` 会让 shell
  不等待、键盘被抢，需 `VideoWatermarkTUI` 垫片；现改为主程序控制台子系统 + GUI 模式
  启动时 `FreeConsole`，去掉垫片（双击 GUI 仅闪一下控制台窗口）。

验证：新增 9 个 `vw` 单测（多行渲染/换行/粘贴/滚轮/窗口图标）与导出、批量的
帧率断言；全量测试、fmt、clippy 通过后重新出双平台产物复测。

## 7. 发布不变量与流程

1. 所有开发在 `fix/*` / `feat/*` 分支（v1.0.0 期间为 `rewrite`，现已删除）；`main` 只接受发布提交。
2. 发布前在工作分支上跑全量测试，并用 `workflow_dispatch` 验证双平台构建。
3. 合并回 `main`（`git switch main && git merge --no-ff <branch>`）。
4. `scripts/release.sh 1.0.0`：更新 CHANGELOG（git-cliff）→ 改版本 → 提交 `chore(release): v1.0.0` → **签名 tag** → 推送。
5. 校验 `git describe --tags --exact-match HEAD` == `v1.0.0`，且 `origin/main` 指向同一提交。
6. CI 构建并创建 Release（notes 由 git-cliff 生成）。发布后不再提交 `main`。

## 8. 风险与对策

| 风险 | 对策 |
|---|---|
| 文字渲染与 Pillow 不完全一致 | 只保证视觉等价；测试断言水印信号/质心，不比对逐字节。M2 实测：同参数下墨迹包围盒一致，IoU 0.6~0.8（hinting/滤波差异） |
| egui 中文输入法/字体 | M7 开始时做 spike；GUI 内置 OFL 中文字体子集；失败则退 Slint（许可降为 GPL-3.0-only） |
| Linux GUI 需要 OpenGL | 写入已知限制；TUI/CLI 不受影响；CI 只跑 headless（`egui::Context::run`）；本机验证用 Xvfb + `LIBGL_ALWAYS_SOFTWARE=1`（WSLg 的 EGL 不可用） |
| 内嵌 ffmpeg 体积/首启解包 | 固定版本 + sha256 + 缓存复用；BtbN GPL 静态版 Linux ffmpeg 约 168MB，**DEFLATE 压缩后约 69MB，release 单文件约 71MB**。未压缩内嵌曾导致本机 9.5GB WSL 在 release codegen 时 OOM；即使压缩后，常量与引擎同 crate 仍会峰值 8GB+，故放入独立 `vw-ffmpeg-data` crate 并关闭 release 优化（实测峰值 0.42GB）；冷缓存首启约 1.2 秒 |
| Windows 控制台 | 主程序控制台子系统 + GUI 模式 `FreeConsole`（双击仅闪一下），去掉 TUI 垫片 |
| TUI 在 Windows 真实终端的交互 | 与 Linux 共用 ratatui/crossterm 代码；CI 覆盖 TestBackend 与非交互退出；M8 打包前后请用户在 Windows 终端实测 |
| 发布后 CI 失败 | 只能发下一个 patch 版本，禁止移动已推送 tag；release 工作流对已存在的 Release 执行补传（clobber），可直接 Re-run |
| AppImage 运行时依赖 | 用户环境需 FUSE（`libfuse2`）；无 FUSE 时文档给出 `--appimage-extract-and-run`；打包用 appimagetool 1.9.1 + 固定的 type2-runtime，避免内建下载器波动 |
| 硬件编码器"名单有、设备没有" | 先 `-encoders` 名单过滤，再对每个候选做一次 0.4s 实测编码；结果按 ffmpeg 指纹缓存。`auto` 回退 libx264，显式指定不可用明确报错；真实 GPU 用例 `VW_TEST_GPU=1` 门控 |
