# 视频水印工具 v1.0.0

跨平台桌面视频水印软件：给视频叠加**平铺**或**移动**的文字 / 图片水印，支持批量处理、GPU 硬件编解码与实时预览。一个程序三种用法：图形界面、终端界面、命令行。

- **单文件、零运行时依赖**：内置固定版本 FFmpeg，无需另行安装 Python、FFmpeg 或运行库。
- **三种入口**：GUI（默认）、TUI（`--tui`）、CLI（脚本化）。
- **真硬件加速**：自动探测 NVENC / Intel Quick Sync / AMD AMF / D3D12VA / Media Foundation，实测可用才启用，否则回退 CPU。
- **兼容旧配置**：0.x 版本保存的 JSON 配置可直接加载。

> v1.0.0 是 Rust 重写版；0.x 的 Python 实现归档在 `old` 分支。

## 下载

从 [Releases](https://github.com/illagerCPR/video-watermark/releases) 下载对应平台的产物。

### Windows（10 / 11，x86_64）

| 文件 | 用途 |
|---|---|
| `VideoWatermark-windows-x86_64.exe` | 主程序：双击打开图形界面，也可在命令行里使用 CLI |
| `VideoWatermarkTUI-windows-x86_64.exe` | 终端界面启动器（TUI 垫片） |

把两个文件放在**同一目录**即可，无需改名。直接运行主程序进入 GUI；在 cmd / PowerShell 里运行 `VideoWatermarkTUI-windows-x86_64.exe` 进入 TUI。

> 主程序是 GUI 子系统程序（双击不弹黑色控制台）。TUI 需要独占键盘，直接运行主程序的 `--tui` 会让 shell 不等待它退出、键盘输入被抢，所以请用上面的启动器。这是 Windows GUI 子系统的已知限制，无法在程序内绕过。

### Linux（x86_64，glibc 2.35+）

**压缩包**（解压即用）：

```bash
tar -xzf VideoWatermark-linux-x86_64.tar.gz
./video-watermark
```

**AppImage**：

```bash
chmod +x VideoWatermark-linux-x86_64.AppImage
./VideoWatermark-linux-x86_64.AppImage
```

AppImage 需要 FUSE（Ubuntu / Debian 上为 `sudo apt install libfuse2`）。没有 FUSE 时可用 `--appimage-extract-and-run` 参数运行。

图形界面需要可用的 OpenGL（3.3+）环境；纯命令行 / TUI 不需要显示环境。

### 验证下载

任何平台都可以运行自检，确认内置 FFmpeg 与编码链路完整：

```bash
./video-watermark --selftest
```

## 图形界面

不带参数运行即打开 GUI：

- 左栏：视频文件、水印来源（文字 / 图片）、字体与样式、平铺或移动参数、时间范围、输出与编码。
- 右栏：预览帧与轨迹示意图、生成按钮、进度与取消。
- 「批量处理…」：把一个目录或多个文件按当前参数导出为 `原名_水印.扩展名`；单文件与批量的进度都会显示处理帧速率。
- 「设置」：切换 FFmpeg 来源（自动 / 强制内置 / 自定义路径）、检测本机硬件编解码器。

窗口大小、最近使用的目录与 FFmpeg 设置会自动记住。

## 终端界面

在**交互式终端**里启动（重定向或管道下会明确报错退出）：

```bash
video-watermark --tui
# 也可以预载 JSON 配置
video-watermark --tui --config cfg.json
```

- `Tab` / `↑↓` 切换字段；文本字段直接输入（`←→` 移动光标，`Home` / `End` 跳到当前行首尾），下拉框用 `←→` 切换，复选框用空格切换。
- 「文字内容」支持多行：`Enter` 换行，`↑↓` 在行间移动光标（到首/末行后再切换字段）。
- 支持鼠标：滚轮滚动字段 / JSON 内容 / 批量列表；点击字段可聚焦（下拉与复选框点击即切换），批量屏可点击列表项与「开始 / 取消」；路径可以直接粘贴（终端支持括号粘贴时整段送入）。
- `F4` 配置 JSON、`F5` 预览帧 + 轨迹、`F6` 轨迹示意图、`F7` 导出、`F8` 批量处理、`F9` 检测硬件。
- `Ctrl+S` 保存配置、`Ctrl+L` 加载配置、`Ctrl+Q` 退出。

## 命令行

```bash
# 平铺文字水印，45° 旋转
video-watermark --input in.mp4 --output out.mp4 --text "机密文件" --angle 45

# 移动图片水印，圆周轨迹，输出缩放到一半
video-watermark --input in.mp4 --output out.mp4 --image logo.png \
    --mode motion --trajectory circle --scale 0.5

# 硬件编码：auto 自动挑选可用 GPU，也可显式指定 nvenc / qsv / amf 等
video-watermark --input in.mp4 --output out.mp4 --text "机密文件" \
    --hw-encoder auto --hw-codec hevc

# 查看最终配置但不处理
video-watermark --print-config --mode tiled --set font_size=64

# 读取 JSON 配置，再覆盖少量字段
video-watermark --config cfg.json --set text_opacity=160 --output out.mp4
```

常用参数：

| 参数 | 说明 |
|---|---|
| `--input <文件>` / `--output <文件>` | 输入 / 输出视频 |
| `--config <文件>` | 读取 JSON 配置（旧版配置可直接用） |
| `--mode tiled\|motion` | 平铺 / 移动水印 |
| `--kind text\|image` | 文字 / 图片水印 |
| `--text <文本>`、`--image <图片>` | 水印内容（`\n` 表示换行） |
| `--angle <角度>` | 平铺水印的旋转角度 |
| `--trajectory <轨迹>` | 移动轨迹：`horizontal`、`vertical`、`diagonal`、`circle`、`figure8`、`infinity`、`sine` |
| `--set k=v` | 覆盖任意配置字段，可重复 |
| `--crf <0-51>`、`--preset <名称>` | 视频质量与编码速度（默认 23 / `medium`） |
| `--scale <倍数>` | 输出缩放比例（1.0 = 原尺寸） |
| `--hw-encoder <名称>` | `auto`（默认）/ `none` / `nvenc` / `qsv` / `amf` / `d3d12va` / `mf` |
| `--hw-codec h264\|hevc` | 硬件编码的视频编码 |
| `--no-hw-decode` | 关闭硬件解码（默认开启，失败自动回退软件解码） |
| `--parallel <N>` | 帧流水线并行度：0 = 自动，1 = 串行 |
| `--ffmpeg <路径>` | 指定外部 FFmpeg；`internal` 表示强制使用内置版本 |
| `--print-config` | 打印最终配置后退出（不处理视频） |
| `--selftest` | 打包自检 |

完整参数见 `video-watermark --help`。

### 硬件编码

`--hw-encoder auto`（默认）会先按 FFmpeg 的编码器名单筛选，再对每个候选做一次极短样片实测，只有真正能编码的设备才会被启用；结果按 FFmpeg 指纹缓存。没有可用硬件时自动回退 libx264。

显式指定 `--hw-encoder nvenc` 等而本机不可用时，程序会报错并列出当前可用的编码器。

### 退出码

| 退出码 | 含义 |
|---|---|
| 0 | 成功 |
| 1 | 处理失败（输入无效、编码错误、取消等） |
| 2 | 命令行用法错误 |

## 配置文件

GUI / TUI 保存的配置、以及 `--config` 读取的配置都是 JSON，字段与 0.x 版本一致，可直接互相加载。GUI 的设置项（FFmpeg 来源、最近目录、窗口大小）单独保存在系统配置目录，不与水印配置混在一起；旧版 QSettings 不会自动迁移，升级后重新选择一次 FFmpeg 来源即可。

## 常见问题

**水印不显示或位置不对？**
确认字体名称在本机存在（GUI / TUI 的下拉框会列出系统字体）；文字水印留空时会使用默认文案。移动水印请检查轨迹与时间范围设置。

**输出没有声音？**
程序会优先直接复制原音轨；容器不支持时会自动回退为 AAC 重编码。

**Linux 上 GUI 打不开？**
确认有可用的 OpenGL 环境；无显示环境（服务器、容器）请使用 CLI 或 TUI。WSL2 的 WSLg 在部分驱动下 EGL 初始化会失败，可改用 Xvfb + 软件渲染验证。

**处理速度慢？**
优先确认硬件编码是否可用（GUI「设置 → 检测硬件」或 `--hw-encoder auto` 的状态输出）；也可用 `--preset faster` / 提高 `--crf` 换取速度。

## 许可

本项目以 **GPL-3.0-or-later** 发布。程序内嵌的 FFmpeg 使用 GPL 构建（BtbN FFmpeg-Builds，版本 8.1.4），其源代码与构建信息见 [docs/FFMPEG.md](docs/FFMPEG.md)。0.x Python 实现（`old` 分支）保持 Unlicense。
