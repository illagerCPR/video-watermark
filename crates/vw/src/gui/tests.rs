// SPDX-License-Identifier: GPL-3.0-or-later
//! GUI headless 测试：用 `egui::Context::run` 驱动真实界面 + 状态机全流程。
//!
//! 需要内置 ffmpeg 与可用字体的用例在缺失时跳过（CI 会先下载内置 ffmpeg）。

use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use eframe::egui;
use vw_core::{encoder, ffbin, probe};

use super::app::{GuiApp, PickPurpose, PreviewKind};
use super::settings::GuiSettings;
use crate::tui::form::Field;

struct TempDir(PathBuf);

impl TempDir {
    fn new(tag: &str) -> Self {
        let nonce = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        let path =
            std::env::temp_dir().join(format!("vw_gui_it_{tag}_{}_{}", std::process::id(), nonce));
        fs::create_dir_all(&path).expect("创建测试目录");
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

fn pipeline_ready() -> Option<PathBuf> {
    if !ffbin::embedded_available() {
        eprintln!("跳过：构建未内嵌 ffmpeg（先运行 scripts/fetch-ffmpeg.sh）");
        return None;
    }
    if vw_core::font::default_font_name().is_none() {
        eprintln!("跳过：系统没有可用字体");
        return None;
    }
    Some(ffbin::ensure_embedded_ffmpeg().expect("解包内置 ffmpeg 失败"))
}

fn sample_video(ffmpeg: &Path, dir: &TempDir, name: &str, seconds: f64) -> PathBuf {
    let path = dir.path().join(name);
    encoder::generate_sample_video(ffmpeg, &path, (320, 180), seconds, 15, true).expect("生成样片");
    path
}

fn app() -> GuiApp {
    let mut app = GuiApp::new(GuiSettings::default());
    // GUI 用例固定 CPU 编码，避免依赖本机 GPU。
    app.form.set_text(Field::HwEncoder, "none");
    app.form.set_bool(Field::HwDecode, false);
    app
}

/// 跑一帧 headless 界面（不创建窗口）。
fn headless_frame(app: &mut GuiApp) {
    let ctx = egui::Context::default();
    let input = egui::RawInput {
        screen_rect: Some(egui::Rect::from_min_size(
            egui::pos2(0.0, 0.0),
            egui::vec2(1280.0, 800.0),
        )),
        ..Default::default()
    };
    let _ = ctx.run(input, |ctx| app.ui(ctx));
}

fn wait_until(
    app: &mut GuiApp,
    label: &str,
    timeout: Duration,
    mut done: impl FnMut(&GuiApp) -> bool,
) {
    let start = Instant::now();
    while start.elapsed() < timeout {
        app.pump();
        if done(app) {
            return;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    panic!("等待「{label}」超时；状态：{}", app.status);
}

#[test]
fn ui_renders_headless_with_every_window() {
    let mut app = app();
    headless_frame(&mut app);
    assert!(app.last_size.is_some());

    app.settings_open = true;
    headless_frame(&mut app);
    app.settings_open = false;

    app.open_batch();
    headless_frame(&mut app);
    assert!(app.batch.is_some());

    app.browse(PickPurpose::Input);
    assert!(app.picker_active(), "应打开内置文件浏览器");
    headless_frame(&mut app);
}

#[test]
fn picker_confirm_uses_typed_path() {
    let dir = TempDir::new("typed");
    let mut app = app();
    app.browse(PickPurpose::Output);
    assert!(app.picker_active());
    let target = dir.path().join("自定义输出.mp4");
    app.picker_set_path(target.display().to_string());
    app.picker_confirm();
    assert!(!app.picker_active());
    assert_eq!(
        app.form.text_value(Field::OutputPath),
        target.display().to_string()
    );
}

#[test]
fn picked_input_sets_output_and_reads_info() {
    let Some(ffmpeg) = pipeline_ready() else {
        return;
    };
    let dir = TempDir::new("pick");
    let input = sample_video(&ffmpeg, &dir, "输入视频.mp4", 0.5);
    let mut app = app();
    app.apply_picked(PickPurpose::Input, input.clone());
    assert_eq!(
        app.form.text_value(Field::InputPath),
        input.display().to_string()
    );
    assert!(
        app.form
            .text_value(Field::OutputPath)
            .ends_with("输入视频_水印.mp4"),
        "输出名：{}",
        app.form.text_value(Field::OutputPath)
    );
    assert!(app.info.contains("320×180"), "info={}", app.info);
    headless_frame(&mut app);
}

#[test]
fn preview_frame_and_sketch_create_textures() {
    let Some(ffmpeg) = pipeline_ready() else {
        return;
    };
    let dir = TempDir::new("preview");
    let input = sample_video(&ffmpeg, &dir, "in.mp4", 0.6);
    let mut app = app();
    app.apply_picked(PickPurpose::Input, input);
    app.form.set_text(Field::PreviewTime, "0.3");

    app.start_preview(PreviewKind::Frame);
    wait_until(&mut app, "预览帧", Duration::from_secs(60), |app| {
        app.preview.is_some()
    });
    headless_frame(&mut app);
    assert!(app.preview_texture.is_some(), "预览应创建纹理");
    assert!(app.preview.as_ref().unwrap().label.contains("视频帧"));

    app.form.set_text(Field::Mode, "motion");
    app.start_preview(PreviewKind::Sketch);
    wait_until(&mut app, "轨迹示意", Duration::from_secs(60), |app| {
        app.preview
            .as_ref()
            .is_some_and(|preview| preview.label.contains("轨迹"))
    });
    headless_frame(&mut app);
}

#[test]
fn export_flow_writes_output() {
    let Some(ffmpeg) = pipeline_ready() else {
        return;
    };
    let dir = TempDir::new("export");
    let input = sample_video(&ffmpeg, &dir, "in.mp4", 0.5);
    let output = dir.path().join("out.mp4");
    let mut app = app();
    app.apply_picked(PickPurpose::Input, input);
    app.form
        .set_text(Field::OutputPath, output.display().to_string());
    app.start_export();
    wait_until(&mut app, "导出完成", Duration::from_secs(120), |app| {
        app.export
            .as_ref()
            .is_some_and(|export| export.finished.is_some())
    });
    let export = app.export.as_ref().unwrap();
    let (ok, message) = export.finished.clone().unwrap();
    assert!(ok, "导出失败：{message}");
    assert!(output.exists());
    let meta = probe::probe(&ffmpeg, &output).expect("探测输出");
    assert!(
        (7..=8).contains(&meta.frames),
        "0.5s@15fps 应为 7~8 帧：{}",
        meta.frames
    );
    assert!(meta.has_audio);
    assert!(app.status.contains("完成"), "status={}", app.status);
    headless_frame(&mut app);
}

#[test]
fn export_cancel_leaves_no_output() {
    let Some(ffmpeg) = pipeline_ready() else {
        return;
    };
    let dir = TempDir::new("cancel");
    let input = sample_video(&ffmpeg, &dir, "in.mp4", 2.0);
    let output = dir.path().join("out.mp4");
    let mut app = app();
    app.apply_picked(PickPurpose::Input, input);
    app.form
        .set_text(Field::OutputPath, output.display().to_string());
    app.start_export();
    app.cancel_export();
    wait_until(&mut app, "取消完成", Duration::from_secs(60), |app| {
        app.export
            .as_ref()
            .is_some_and(|export| export.finished.is_some())
    });
    let export = app.export.as_ref().unwrap();
    let (ok, message) = export.finished.clone().unwrap();
    assert!(!ok, "取消不应报成功：{message}");
    assert!(message.contains("取消"), "{message}");
    assert!(!output.exists(), "取消后不应留下输出");
}

#[test]
fn batch_flow_processes_directory() {
    let Some(ffmpeg) = pipeline_ready() else {
        return;
    };
    let dir = TempDir::new("batch");
    let input_dir = dir.path().join("in");
    fs::create_dir_all(&input_dir).unwrap();
    sample_video(&ffmpeg, &dir, "a.mp4", 0.4);
    fs::copy(dir.path().join("a.mp4"), input_dir.join("a.mp4")).unwrap();
    fs::copy(dir.path().join("a.mp4"), input_dir.join("b.mp4")).unwrap();
    let out_dir = dir.path().join("out");

    let mut app = app();
    app.open_batch();
    app.batch_add_paths_many(vec![input_dir]);
    assert_eq!(app.batch.as_ref().unwrap().inputs.len(), 2);
    if let Some(batch) = app.batch.as_mut() {
        batch.out_dir = out_dir.display().to_string();
    }
    app.batch_start();
    wait_until(&mut app, "批量完成", Duration::from_secs(180), |app| {
        app.batch
            .as_ref()
            .is_some_and(|batch| batch.summary.is_some())
    });
    let batch = app.batch.as_ref().unwrap();
    let summary = batch.summary.unwrap();
    assert_eq!((summary.ok, summary.fail), (2, 0));
    assert!(!summary.cancelled);
    for name in ["a_水印.mp4", "b_水印.mp4"] {
        let path = out_dir.join(name);
        assert!(path.exists(), "缺少输出：{}", path.display());
        let meta = probe::probe(&ffmpeg, &path).expect("探测批量输出");
        assert!(meta.has_audio);
    }
    headless_frame(&mut app);
}

#[test]
fn batch_cancel_leaves_no_outputs() {
    let Some(ffmpeg) = pipeline_ready() else {
        return;
    };
    let dir = TempDir::new("batch_cancel");
    let input_dir = dir.path().join("in");
    fs::create_dir_all(&input_dir).unwrap();
    sample_video(&ffmpeg, &dir, "a.mp4", 1.0);
    fs::copy(dir.path().join("a.mp4"), input_dir.join("a.mp4")).unwrap();
    fs::copy(dir.path().join("a.mp4"), input_dir.join("b.mp4")).unwrap();
    let out_dir = dir.path().join("out");

    let mut app = app();
    app.open_batch();
    app.batch_add_paths_many(vec![input_dir]);
    if let Some(batch) = app.batch.as_mut() {
        batch.out_dir = out_dir.display().to_string();
    }
    app.batch_start();
    app.batch_cancel();
    wait_until(&mut app, "批量取消", Duration::from_secs(60), |app| {
        app.batch
            .as_ref()
            .is_some_and(|batch| batch.summary.is_some())
    });
    let batch = app.batch.as_ref().unwrap();
    let summary = batch.summary.unwrap();
    assert!(summary.cancelled, "应标记取消：{summary:?}");
    assert_eq!(summary.ok + summary.fail, 0);
    if out_dir.exists() {
        assert_eq!(
            fs::read_dir(&out_dir).unwrap().count(),
            0,
            "取消后不应有输出"
        );
    }
}

#[test]
fn hardware_detect_fills_settings_text() {
    let Some(_ffmpeg) = pipeline_ready() else {
        return;
    };
    let mut app = app();
    app.detect_hardware();
    wait_until(&mut app, "硬件检测", Duration::from_secs(120), |app| {
        app.hw_text.is_some()
    });
    let text = app.hw_text.as_ref().unwrap();
    assert!(
        text.contains("硬件解码器") || text.contains("硬件编码器"),
        "{text}"
    );
    app.settings_open = true;
    headless_frame(&mut app);
}

#[test]
fn installs_chinese_font_when_available() {
    let Some(name) = vw_core::font::default_font_name() else {
        return;
    };
    if vw_core::font::resolve_font_path(&name).is_none() {
        return;
    }
    let ctx = egui::Context::default();
    assert!(super::install_chinese_font(&ctx), "应能安装中文字体");
}

#[test]
fn window_icon_has_expected_size() {
    let icon = super::window_icon().expect("内置图标应可解码");
    assert_eq!(icon.width, 256);
    assert_eq!(icon.height, 256);
    assert_eq!(icon.rgba.len(), 256 * 256 * 4);
}
