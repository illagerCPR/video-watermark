# 内置 ffmpeg 说明

本文面向开发者，记录 v1.0.0 内置 ffmpeg 的来源、校验、解包与解析规则。

## 1. 固定版本

| 项目 | 值 |
|---|---|
| 来源 | [BtbN/FFmpeg-Builds](https://github.com/BtbN/FFmpeg-Builds)（GitHub Release，不可变 tag） |
| Release | `autobuild-2026-12-06-12-40` |
| FFmpeg | `n8.1.4-4-g49be4137df`（8.1 分支） |
| 构建 | GPL 静态构建（含 libx264、NVENC / QSV / AMF / MF / D3D12VA 等硬件编码器） |
| Linux 包 | `ffmpeg-n8.1.4-4-g49be4137df-linux64-gpl-8.1.tar.xz`，sha256 `8b309a5a7024eb1b5e34d2fed70a329f5194b50cdfbcd5b26ddff9f879a78089` |
| Windows 包 | `ffmpeg-n8.1.4-4-g49be4137df-win64-gpl-8.1.zip`，sha256 `8e01578448bbc41105c7d5f1d7310c1c20675cf44f84fee56522b56c8c76d34e` |

`scripts/fetch-ffmpeg.sh` 负责下载、校验归档 sha256、解出唯一的
`bin/ffmpeg[.exe]`，放到 `vendor/ffmpeg/<平台>/`（已 gitignore），并写入
`manifest.txt`（记录二进制 sha256，供后续复用与 build.rs 校验）。

```bash
# 当前平台
scripts/fetch-ffmpeg.sh
# 指定平台（CI / 交叉构建准备）
scripts/fetch-ffmpeg.sh --platform linux-x86_64
scripts/fetch-ffmpeg.sh --platform windows-x86_64
# 双平台
scripts/fetch-ffmpeg.sh --platform all
```

脚本可重复执行：二进制与 manifest 都匹配时直接跳过，不重复下载。

## 2. 体积与构建

- Linux 版 `ffmpeg` 实测 **175,572,496 字节（约 168 MiB）**，
  sha256 `783511ae71511d5559dafcd6f14ae1b7153372afe4f56d2643948c5c2bf4c0bc`；
  压缩嵌入后 release 主程序约 67MB。
- Windows 版 `ffmpeg.exe` 实测约 **161 MiB**（CI 解包体积），
  sha256 `ffbc63d7221c7965ee88e88107823cec2f52176ae7d3cf152a82bcd9b18a5276`；
  压缩嵌入后体积以 CI 构建产物为准。
- `crates/vw-ffmpeg-data/build.rs` 先以 DEFLATE（level 6）压缩目标平台的
  二进制，再由独立 crate `vw-ffmpeg-data` 用 `include_bytes!` 承载压缩数据：
  - Linux 版 168MB 压缩后约 **69MB**（69,294,926 字节），release 单文件约 71MB；
  - **必须独立成 crate 并设置 `[profile.release.package.vw-ffmpeg-data]
    opt-level = 0`**：69MB 常量若和引擎代码一起参与 release codegen，
    rustc 峰值内存超过 8GB（本机 9.5GB WSL 实测 OOM）；拆分后实测峰值约
    **0.42GB**，release 构建约 30 秒；
  - 运行时解包时流式解压并同步计算 sha256，不会一次性占用上百 MB 内存。
- 因此：
  - **debug 构建**允许缺失（便于纯代码检查），此时 `ffbin` 退化为系统
    ffmpeg 或报错；
  - **release 构建**缺少二进制会直接失败（可用 `VW_ALLOW_MISSING_FFMPEG=1`
    临时绕过，仅调试用）；
  - 可用 `VW_FFMPEG_FILE=<路径>` / `VW_FFMPEG_DIR=<目录>` 覆盖查找位置。
- 构建期只有 fetch 脚本联网；程序运行时**不联网**。

## 3. 运行时解包

- 目标目录：`directories::ProjectDirs::from("io.github", "illagerCPR",
  "video-watermark").cache_dir()/ffmpeg/`（Linux 实测
  `~/.cache/video-watermark/ffmpeg/`；可用 `VW_FFMPEG_CACHE_DIR` 覆盖）。
- 文件名为 `ffmpeg-<sha256 前 16 位>[.exe]`，不同版本自然分离。
- 解包流程：流式 DEFLATE 解压到同目录唯一临时文件（同时计算并校验
  sha256 / 长度）→ Unix `chmod 755` → 原子 rename；并发启动多个实例时
  最多重复写一次，最终文件一致。冷缓存首启实测约 1.2 秒（含解压与自检编码）。
- 缓存命中时优先读取 `<文件>.sha256` 标记（避免每次启动重算上百 MB）；
  标记缺失或不可信时完整校验一次。
- 旧版本文件与临时文件会被尽量清理（占用/权限问题静默忽略）。

## 4. ffmpeg 解析优先级

实现见 `crates/vw-core/src/ffbin.rs`，与 0.x `app/core/ffbin.py` 对齐：

1. **显式指定**：`--ffmpeg PATH|internal` / 环境变量
   `VIDEO_WATERMARK_FFMPEG`。
   - `internal`：强制内置；
   - 路径必须可运行，失败直接报错，**不静默回退**。
2. **兼容兜底**：用户已设置 `IMAGEIO_FFMPEG_EXE` 时尊重之（只读，不写入）。
3. **自动**：
   - 内置二进制自带硬件编码器（`*_nvenc/_qsv/_amf/_mf/_d3d12va`）→ 内置；
   - 否则探测 `PATH` 上的系统 `ffmpeg`，若它比内置多出硬件编码器且可运行
     → 切换系统 ffmpeg；
   - 其余情况（含所有异常）→ 内置二进制。

`VIDEO_WATERMARK_FFBIN_DEBUG=1` 时把决策过程追加到
`<临时目录>/video_watermark_ffbin_debug.log`（沿用 0.x 文件名）。

### 硬件编码器探测

`-encoders` 只能说明二进制里编译了某编码器，不代表本机有对应设备，因此
`crates/vw-core/src/hwaccel.rs` 会在名单过滤后再对每个候选做一次极短实测
编码。结果按 ffmpeg 二进制指纹缓存在
`config_dir/hw_encoders.json`（空结果不落盘）；`auto` 无可用硬件回退
libx264，显式指定不可用则报错。真实 GPU 用例需 `VW_TEST_GPU=1`。

## 5. 相关环境变量

| 变量 | 作用 |
|---|---|
| `VIDEO_WATERMARK_FFMPEG` | 显式 ffmpeg 路径或 `internal` |
| `IMAGEIO_FFMPEG_EXE` | 0.x 兼容覆写点（只读） |
| `VIDEO_WATERMARK_FFBIN_DEBUG` | `1` 时输出解析决策日志 |
| `VW_FFMPEG_CACHE_DIR` | 覆盖运行时解包缓存根目录（测试/运维） |
| `VW_FFMPEG_FILE` / `VW_FFMPEG_DIR` | 构建期覆盖 vendor 二进制位置 |
| `VW_ALLOW_MISSING_FFMPEG` | 构建期允许 release 不内嵌（仅调试） |
