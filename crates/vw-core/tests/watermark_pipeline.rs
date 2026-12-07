// SPDX-License-Identifier: GPL-3.0-or-later
//! M2 端到端验收：水印合成接入编码管道、预览帧渲染。
//!
//! 与 `ffmpeg_pipeline.rs` 一样，没有内嵌 ffmpeg 时整体跳过；CI 会先执行
//! `scripts/fetch-ffmpeg.sh`，因此这里是真实链路测试。

use std::ffi::OsString;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;

use vw_core::compositor::WatermarkFilter;
use vw_core::config::{MODE_MOTION, WatermarkConfig};
use vw_core::encoder::{self, EncodeSettings, IdentityFilter, ProcessOptions, RawFrameReader};
use vw_core::ffbin;
use vw_core::preview::{self, PreviewError};
use vw_core::probe::{self, MediaInfo};
use vw_core::subproc;

struct TempDir(PathBuf);

impl TempDir {
    fn new(tag: &str) -> Self {
        let nonce = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        let path =
            std::env::temp_dir().join(format!("vw_wm_it_{tag}_{}_{}", std::process::id(), nonce));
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

fn run_ffmpeg(exe: &Path, args: &[OsString]) {
    let captured = subproc::run_capture(exe, args, Duration::from_secs(180))
        .unwrap_or_else(|err| panic!("运行 ffmpeg 失败：{err}"));
    assert!(
        captured.status.success(),
        "ffmpeg 退出码 {:?}：{}",
        captured.status.code(),
        captured.stderr_tail(1000)
    );
}

fn decode_first_frame(ffmpeg: &Path, path: &Path) -> (MediaInfo, Vec<u8>) {
    let (mut reader, meta) = RawFrameReader::open_for(ffmpeg, path, false).expect("打开帧读取器");
    let mut frame = vec![0u8; meta.width as usize * meta.height as usize * 3];
    let read = reader.read_frame(&mut frame).expect("读取第一帧");
    assert!(read, "视频应至少有一帧");
    // 只读一帧就关闭管道，ffmpeg 会以 Broken pipe 结束；这不是失败。
    let _ = reader.close();
    (meta, frame)
}

fn generate_black_video(ffmpeg: &Path, path: &Path) {
    run_ffmpeg(
        ffmpeg,
        &[
            "-hide_banner".into(),
            "-loglevel".into(),
            "error".into(),
            "-y".into(),
            "-f".into(),
            "lavfi".into(),
            "-i".into(),
            "color=c=black:s=320x180:d=0.6:r=15".into(),
            "-c:v".into(),
            "libx264".into(),
            "-pix_fmt".into(),
            "yuv420p".into(),
            "-crf".into(),
            "18".into(),
            "-preset".into(),
            "ultrafast".into(),
            path.as_os_str().to_owned(),
        ],
    );
}

fn encode_with_filter(
    ffmpeg: &Path,
    input: &Path,
    output: &Path,
    filter: &dyn vw_core::encoder::FrameFilter,
) -> encoder::ProcessStats {
    let mut options = ProcessOptions::new(ffmpeg, input, output);
    options.settings = EncodeSettings {
        hw_decode: false,
        hw_encoder: "none".to_string(),
        ..EncodeSettings::default()
    };
    encoder::process(options, filter).expect("编码流程应成功")
}

fn changed_pixels(a: &[u8], b: &[u8], threshold: u8) -> usize {
    a.chunks_exact(3)
        .zip(b.chunks_exact(3))
        .filter(|(left, right)| {
            left.iter()
                .zip(right.iter())
                .any(|(x, y)| x.abs_diff(*y) > threshold)
        })
        .count()
}

#[test]
fn watermark_roundtrip_keeps_frames_and_audio() {
    let Some(ffmpeg) = embedded_ffmpeg() else {
        return;
    };
    if vw_core::font::default_font_name().is_none() {
        eprintln!("跳过：系统没有可用字体");
        return;
    }
    let dir = TempDir::new("roundtrip");
    let input = dir.path().join("sample.mp4");
    encoder::generate_sample_video(&ffmpeg, &input, (320, 180), 0.6, 15, true).expect("生成样片");
    let plain = dir.path().join("plain.mp4");
    let marked = dir.path().join("marked.mp4");

    let plain_stats = encode_with_filter(&ffmpeg, &input, &plain, &IdentityFilter);

    let cfg = WatermarkConfig {
        text: "M2".to_string(),
        font_size: 36,
        text_color: [255, 255, 255],
        text_opacity: 255,
        angle: 0.0,
        tile_dx: 80,
        tile_dy: 60,
        start_sec: 0.0,
        end_sec: None,
        ..WatermarkConfig::default()
    };
    let filter =
        WatermarkFilter::new(&cfg, plain_stats.width, plain_stats.height).expect("水印过滤器");
    let marked_stats = encode_with_filter(&ffmpeg, &input, &marked, &filter);

    assert_eq!(plain_stats.frames, marked_stats.frames, "帧数应保持不变");
    assert_eq!(plain_stats.width, marked_stats.width);
    assert_eq!(plain_stats.height, marked_stats.height);

    let plain_meta = probe::probe(&ffmpeg, &plain).expect("探测基准样片");
    let marked_meta = probe::probe(&ffmpeg, &marked).expect("探测水印样片");
    assert!(plain_meta.has_audio, "基准样片应保留音轨");
    assert!(marked_meta.has_audio, "水印输出应保留音轨");
    assert_eq!(plain_meta.frames, marked_meta.frames, "探测帧数应一致");

    let (_, plain_frame) = decode_first_frame(&ffmpeg, &plain);
    let (_, marked_frame) = decode_first_frame(&ffmpeg, &marked);
    let changed = changed_pixels(&plain_frame, &marked_frame, 60);
    assert!(changed > 200, "水印在成品中不可见（差异像素 {changed}）");
    assert!(
        changed < plain_frame.len() / 3,
        "差异像素过多，可能整帧被破坏（{changed}）"
    );

    // 输出目录不应残留临时文件。
    let leftovers: Vec<_> = fs::read_dir(dir.path())
        .expect("读取目录")
        .flatten()
        .filter(|entry| entry.file_name().to_string_lossy().starts_with(".vw_tmp_"))
        .collect();
    assert!(leftovers.is_empty(), "不应残留临时文件");
}

#[test]
fn serial_and_parallel_match_with_scale_motion_and_rotation() {
    let Some(ffmpeg) = embedded_ffmpeg() else {
        return;
    };
    let dir = TempDir::new("pipeline_matrix");
    let input = dir.path().join("sample.mp4");
    encoder::generate_sample_video(&ffmpeg, &input, (320, 180), 0.8, 15, true).expect("生成样片");

    let logo_path = dir.path().join("logo.png");
    image::RgbaImage::from_pixel(90, 60, image::Rgba([255, 40, 40, 255]))
        .save(&logo_path)
        .expect("写入测试 logo");

    let cfg = WatermarkConfig {
        kind: vw_core::config::KIND_IMAGE.to_string(),
        image_path: logo_path.display().to_string(),
        mode: MODE_MOTION.to_string(),
        trajectory: "figure8".to_string(),
        motion_scale: 0.2,
        motion_rotate: true,
        start_sec: 0.1,
        end_sec: Some(0.7),
        ..WatermarkConfig::default()
    };

    let mut outputs = Vec::new();
    for (name, parallel) in [("serial", 1usize), ("parallel", 4usize)] {
        let output = dir.path().join(format!("{name}.mp4"));
        let settings = EncodeSettings {
            scale: 0.5,
            parallel,
            hw_decode: false,
            hw_encoder: "none".to_string(),
            ..EncodeSettings::default()
        };
        let filter = WatermarkFilter::new(&cfg, 160, 90).expect("水印过滤器");
        let options = ProcessOptions {
            ffmpeg: &ffmpeg,
            input: &input,
            output: &output,
            settings,
            cancel: None,
            progress: None,
        };
        let stats = encoder::process(options, &filter).expect("编码应成功");
        assert_eq!((stats.width, stats.height), (160, 90));
        assert_eq!(stats.frames, 12);
        outputs.push(output);
    }

    let serial = fs::read(&outputs[0]).expect("读取串行输出");
    let parallel = fs::read(&outputs[1]).expect("读取并行输出");
    assert!(serial == parallel, "缩放+移动+旋转路径串并输出不一致");

    let meta = probe::probe(&ffmpeg, &outputs[0]).expect("探测输出");
    assert_eq!((meta.width, meta.height), (160, 90));
    assert!(meta.has_audio, "输出应保留音轨");
}

#[test]
fn preview_frame_renders_watermark_and_scales() {
    let Some(ffmpeg) = embedded_ffmpeg() else {
        return;
    };
    if vw_core::font::default_font_name().is_none() {
        eprintln!("跳过：系统没有可用字体");
        return;
    }
    let dir = TempDir::new("preview");
    let input = dir.path().join("black.mp4");
    generate_black_video(&ffmpeg, &input);

    let cfg = WatermarkConfig {
        text: "M2".to_string(),
        font_size: 30,
        text_color: [255, 255, 255],
        text_opacity: 255,
        angle: 0.0,
        tile_dx: 70,
        tile_dy: 50,
        ..WatermarkConfig::default()
    };
    let full = preview::render_preview_frame(&ffmpeg, &input, &cfg, 0.0, 0).expect("渲染预览帧");
    assert_eq!((full.width, full.height), (320, 180));
    assert_eq!(full.rgba.len(), 320 * 180 * 4);
    let bright = full
        .rgba
        .chunks_exact(4)
        .filter(|px| px[0] > 200 && px[1] > 200 && px[2] > 200)
        .count();
    assert!(bright > 200, "预览帧中水印像素过少：{bright}");

    let scaled =
        preview::render_preview_frame(&ffmpeg, &input, &cfg, 0.0, 160).expect("缩放预览帧");
    assert_eq!((scaled.width, scaled.height), (160, 90));
}

#[test]
fn preview_reports_frame_out_of_range() {
    let Some(ffmpeg) = embedded_ffmpeg() else {
        return;
    };
    let dir = TempDir::new("preview_range");
    let input = dir.path().join("black.mp4");
    generate_black_video(&ffmpeg, &input);
    let cfg = WatermarkConfig {
        mode: MODE_MOTION.to_string(),
        ..WatermarkConfig::default()
    };
    let result = preview::render_preview_frame(&ffmpeg, &input, &cfg, 30.0, 0);
    assert!(
        matches!(result, Err(PreviewError::FrameOutOfRange { .. })),
        "越界时刻应报错，实际：{result:?}"
    );
}
