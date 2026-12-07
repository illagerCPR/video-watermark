# 视频水印工具 v1.0.0（Rust 重写中）

本项目正在从 Python 重写为 Rust，目标版本 **v1.0.0**：保留 GUI / TUI / CLI 三入口与全部水印、编码、批量、预览、硬件加速能力。

- 重写计划与里程碑：[docs/REWRITE_PLAN.md](docs/REWRITE_PLAN.md)
- 0.x Python 实现（v0.5.7，Unlicense）：`old` 分支
- 协作与发布规范：[CONTRIBUTING.md](CONTRIBUTING.md)

> 当前 `rewrite` 分支处于重写阶段：命令行已可用，图形界面、终端界面与批量等功能仍在开发。
> 面向用户的完整 README 将在 v1.0.0 发布前重写。

## 命令行

```bash
# 平铺文字水印，45° 旋转
video-watermark --input in.mp4 --output out.mp4 --text "机密文件" --angle 45

# 移动图片水印，圆周轨迹，输出缩放到一半
video-watermark --input in.mp4 --output out.mp4 --image logo.png \
    --mode motion --trajectory circle --scale 0.5

# 只查看最终配置
video-watermark --print-config --mode tiled --set font_size=64

# 打包自检
video-watermark --selftest
```

全部参数见 `video-watermark --help`。
