// SPDX-License-Identifier: GPL-3.0-or-later
//! M4 硬件编解码验收：显式不可用编码器的错误路径（无 GPU 也能跑）+ 真实
//! NVENC 编码/硬解（`VW_TEST_GPU=1` 门控，本机实测）。
//!
//! 没有内嵌 ffmpeg 时整体跳过（CI 会先执行 `scripts/fetch-ffmpeg.sh`）。

use std::fs;
use std::path::{Path, PathBuf};

use vw_core::encoder::{self, EncodeError, EncodeSettings, IdentityFilter, ProcessOptions};
use vw_core::ffbin;
use vw_core::hwaccel;
use vw_core::probe;

struct TempDir(PathBuf);

impl TempDir {
    fn new(tag: &str) -> Self {
        let nonce = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        let path =
            std::env::temp_dir().join(format!("vw_hw_it_{tag}_{}_{}", std::process::id(), nonce));
        fs::create_dir_all(&path).expect("创建测试临时目录");
        Self(path)
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn embedded_ffmpeg() -> Option<PathBuf> {
    if !ffbin::embedded_available() {
        eprintln!("跳过：构建未内嵌 ffmpeg（先运行 scripts/fetch-ffmpeg.sh）");
        return None;
    }
    Some(ffbin::ensure_embedded_ffmpeg().expect("解包内置 ffmpeg 失败"))
}

/// 真实 GPU 用例只在显式开启时运行（CI 机器没有显卡）。
fn gpu_enabled() -> bool {
    std::env::var("VW_TEST_GPU").is_ok_and(|value| value == "1")
}

fn encode(
    ffmpeg: &Path,
    input: &Path,
    output: &Path,
    hw_encoder: &str,
    hw_codec: &str,
    hw_decode: bool,
) -> Result<encoder::ProcessStats, EncodeError> {
    let settings = EncodeSettings {
        hw_encoder: hw_encoder.to_string(),
        hw_codec: hw_codec.to_string(),
        hw_decode,
        ..EncodeSettings::default()
    };
    encoder::process(
        ProcessOptions {
            ffmpeg,
            input,
            output,
            settings,
            cancel: None,
            progress: None,
        },
        &IdentityFilter,
    )
}

#[test]
fn explicit_unavailable_encoder_is_rejected_without_output() {
    let Some(ffmpeg) = embedded_ffmpeg() else {
        return;
    };
    let dir = TempDir::new("reject");
    let sample = dir.path().join("sample.mp4");
    encoder::generate_sample_video(&ffmpeg, &sample, (160, 90), 0.4, 15, false).expect("生成样片");
    let output = dir.path().join("out.mp4");

    // d3d12va 只支持 HEVC：请求 H.264 必然不可用，与机器有没有 GPU 无关。
    let err = encode(&ffmpeg, &sample, &output, "d3d12va", "h264", false)
        .expect_err("显式指定不可用编码器必须报错");
    let text = err.to_string();
    assert!(
        text.contains("Microsoft D3D12VA 硬件编码器不可用"),
        "错误应说明具体编码器：{text}"
    );
    assert!(
        text.contains("当前 ffmpeg："),
        "错误应带上当前 ffmpeg：{text}"
    );
    assert!(!output.exists(), "失败时不应留下输出文件");

    // 同一进程内再次调用走缓存，顺带验证探测描述（含硬件解码器摘要）。
    let description = hwaccel::describe_available(&ffmpeg);
    assert!(
        description.contains("硬件解码器："),
        "描述应包含硬件解码信息：{description}"
    );
}

#[test]
fn none_and_auto_never_claim_hardware_they_cannot_use() {
    let Some(ffmpeg) = embedded_ffmpeg() else {
        return;
    };
    let dir = TempDir::new("fallback");
    let sample = dir.path().join("sample.mp4");
    encoder::generate_sample_video(&ffmpeg, &sample, (160, 90), 0.4, 15, true).expect("生成样片");

    // none：固定 libx264，不探测硬件。
    let cpu = dir.path().join("cpu.mp4");
    let stats = encode(&ffmpeg, &sample, &cpu, "none", "hevc", false).expect("CPU 编码应成功");
    assert_eq!(stats.codec, hwaccel::LIBX264);

    // auto：无硬件时回退 libx264，有硬件时选中检测到的那一个（两者都必须成功）。
    let auto = dir.path().join("auto.mp4");
    let stats = encode(&ffmpeg, &sample, &auto, "auto", "h264", false).expect("auto 编码应成功");
    let available = hwaccel::detect_encoders(&ffmpeg);
    let expected = ["nvenc", "qsv", "amf", "d3d12va", "mf"]
        .iter()
        .find(|id| {
            available
                .get(**id)
                .is_some_and(|codecs| codecs.iter().any(|codec| codec == "h264"))
        })
        .map(|id| format!("h264_{id}"))
        .unwrap_or_else(|| hwaccel::LIBX264.to_string());
    assert_eq!(stats.codec, expected);

    let meta = probe::probe(&ffmpeg, &auto).expect("探测 auto 输出");
    assert!(meta.has_audio, "auto 输出应保留音轨");
}

#[test]
fn nvenc_encodes_h264_and_hevc_when_gpu_enabled() {
    if !gpu_enabled() {
        eprintln!("跳过：设置 VW_TEST_GPU=1 才运行真实 NVENC 用例");
        return;
    }
    let Some(ffmpeg) = embedded_ffmpeg() else {
        return;
    };
    let available = hwaccel::detect_encoders(&ffmpeg);
    let nvenc = available.get("nvenc").cloned().unwrap_or_default();
    assert!(
        nvenc.iter().any(|codec| codec == "h264"),
        "VW_TEST_GPU=1 但未检测到 NVENC H.264：{available:?}"
    );

    let dir = TempDir::new("nvenc");
    let sample = dir.path().join("sample.mp4");
    encoder::generate_sample_video(&ffmpeg, &sample, (320, 180), 0.6, 15, true).expect("生成样片");

    let h264 = dir.path().join("h264.mp4");
    let stats =
        encode(&ffmpeg, &sample, &h264, "nvenc", "h264", false).expect("NVENC H.264 应成功");
    assert_eq!(stats.codec, "h264_nvenc");
    let meta = probe::probe(&ffmpeg, &h264).expect("探测 NVENC 输出");
    assert!(meta.frames > 0, "NVENC 输出应为非空视频");
    assert!(meta.has_audio, "NVENC 输出应保留音轨");

    let hevc = dir.path().join("hevc.mp4");
    let stats = encode(&ffmpeg, &sample, &hevc, "nvenc", "hevc", false).expect("NVENC HEVC 应成功");
    assert_eq!(stats.codec, "hevc_nvenc");

    // auto 应选中 NVENC；同时验证 -hwaccel auto（失败会回退软解，不能崩）。
    let auto = dir.path().join("auto.mp4");
    let stats = encode(&ffmpeg, &sample, &auto, "auto", "h264", true).expect("auto + 硬解应成功");
    assert_eq!(stats.codec, "h264_nvenc");
    let meta = probe::probe(&ffmpeg, &auto).expect("探测 auto + 硬解输出");
    assert!(meta.frames > 0 && meta.has_audio);
}
