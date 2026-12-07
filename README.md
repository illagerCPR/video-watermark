# 视频水印工具 v1.0.0（Rust 重写中）

本项目正在从 Python 重写为 Rust，目标版本 **v1.0.0**：保留 GUI / TUI / CLI 三入口与全部水印、编码、批量、预览、硬件加速能力。

- 重写计划与里程碑：[docs/REWRITE_PLAN.md](docs/REWRITE_PLAN.md)
- 0.x Python 实现（v0.5.7，Unlicense）：`old` 分支
- 协作与发布规范：[CONTRIBUTING.md](CONTRIBUTING.md)

> 当前 `rewrite` 分支处于重写阶段：图形界面、终端界面、命令行、批量与硬件加速均已可用。
> 面向用户的完整 README 将在 v1.0.0 发布前重写。

## 图形界面（GUI）

不带参数直接运行：

```bash
video-watermark
```

左侧调整水印与编码参数，右侧预览帧 / 轨迹示意图并生成视频；「批量处理…」
复用当前参数批量导出；「设置」里可切换 ffmpeg 来源（自动 / 强制内置 /
自定义路径）、检测本机硬件编解码器。窗口大小、最近目录与 ffmpeg 设置会自动
记住。Linux 需要可用的 OpenGL 环境。

## 命令行

```bash
# 平铺文字水印，45° 旋转
video-watermark --input in.mp4 --output out.mp4 --text "机密文件" --angle 45

# 移动图片水印，圆周轨迹，输出缩放到一半
video-watermark --input in.mp4 --output out.mp4 --image logo.png \
    --mode motion --trajectory circle --scale 0.5

# 硬件编码：auto 自动挑选可用 GPU，也可显式指定 nvenc/qsv/amf 等
video-watermark --input in.mp4 --output out.mp4 --text "机密文件" \
    --hw-encoder auto --hw-codec hevc

# 只查看最终配置
video-watermark --print-config --mode tiled --set font_size=64

# 打包自检
video-watermark --selftest
```

`--hw-encoder` 可选 `auto`（默认，自动挑选可用 GPU）、`none`（强制 CPU）或
`nvenc` / `qsv` / `amf` / `d3d12va` / `mf`。没有可用硬件时 `auto` 自动回退
libx264；显式指定的编码器不可用会直接报错（附当前可用列表）。硬件解码默认
开启（`-hwaccel auto`，失败自动回退软件解码），可用 `--no-hw-decode` 关闭。

全部参数见 `video-watermark --help`。

## 终端界面（TUI）

在**交互式终端**里启动（重定向 / 管道下会明确报错退出）：

```bash
video-watermark --tui
# 也可以用 JSON 配置预载表单
video-watermark --tui --config cfg.json
```

- `Tab` / `↑↓` 切换字段；文本字段直接输入（`←→` 移动光标，`Home`/`End` 跳转），
  下拉框用 `←→` 切换，复选框用空格切换。
- `F4` 预览配置 JSON、`F5` 预览帧 + 轨迹、`F6` 轨迹示意、`F7` 导出、
  `F8` 批量处理、`F9` 检测硬件。
- `Ctrl+S` 保存配置、`Ctrl+L` 加载配置、`Ctrl+Q` 退出。
