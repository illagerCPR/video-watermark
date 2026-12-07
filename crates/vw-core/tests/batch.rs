// SPDX-License-Identifier: GPL-3.0-or-later
//! M5 批量端到端：扫描/命名、串行与并行、双层进度、取消、失败统计。
//!
//! 需要内置 ffmpeg 与可用字体（水印要渲染文字）；缺失时跳过。

use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};

use vw_core::batch::{self, BatchParams, BatchSummary, Job};
use vw_core::config::WatermarkConfig;
use vw_core::encoder;
use vw_core::ffbin;
use vw_core::probe;
use vw_core::subproc::CancelToken;

struct TempDir(PathBuf);

impl TempDir {
    fn new(tag: &str) -> Self {
        let nonce = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        let path =
            std::env::temp_dir().join(format!("vw_batch_{tag}_{}_{}", std::process::id(), nonce));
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

/// 文字水印需要字体；没有就跳过（CI 的 ubuntu/windows 都自带中文字体或回退）。
fn ready() -> Option<(PathBuf, WatermarkConfig)> {
    let ffmpeg = embedded_ffmpeg()?;
    if vw_core::font::default_font_name().is_none() {
        eprintln!("跳过：系统没有可用字体");
        return None;
    }
    Some((ffmpeg, WatermarkConfig::default()))
}

/// 批量参数固定 CPU 编码 + 软件解码，保证输出可逐字节比较。
fn cpu_params(ffmpeg: &Path) -> BatchParams {
    BatchParams {
        ffmpeg: ffmpeg.to_path_buf(),
        crf: 23,
        preset: "veryfast".to_string(),
        scale: 1.0,
        hw_encoder: "none".to_string(),
        hw_codec: "h264".to_string(),
        hw_decode: false,
    }
}

fn make_samples(ffmpeg: &Path, dir: &Path, names: &[&str]) -> Vec<PathBuf> {
    let template = dir.join("template.mp4");
    encoder::generate_sample_video(ffmpeg, &template, (320, 180), 0.8, 15, true).expect("生成样片");
    names
        .iter()
        .map(|name| {
            let path = dir.join(name);
            fs::copy(&template, &path).expect("复制样片");
            path
        })
        .collect()
}

fn video_files(dir: &Path) -> Vec<PathBuf> {
    let mut files: Vec<PathBuf> = fs::read_dir(dir)
        .expect("读取输出目录")
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| path.is_file())
        .collect();
    files.sort();
    files
}

#[test]
fn scan_finds_videos_recursively_and_sorts() {
    let dir = TempDir::new("scan");
    fs::create_dir_all(dir.path().join("sub")).unwrap();
    for name in ["b.MOV", "a.mp4", "notes.txt"] {
        fs::write(dir.path().join(name), b"x").unwrap();
    }
    fs::write(dir.path().join("sub/c.mkv"), b"x").unwrap();
    fs::write(dir.path().join("sub/logo.png"), b"x").unwrap();

    let found = batch::scan_videos(dir.path());
    let names: Vec<String> = found
        .iter()
        .map(|path| {
            path.strip_prefix(dir.path())
                .unwrap()
                .to_string_lossy()
                .into_owned()
        })
        .collect();
    assert_eq!(names, ["a.mp4", "b.MOV", "sub/c.mkv"]);

    // 直接给文件：不再看扩展名（旧版语义）。
    let one = dir.path().join("notes.txt");
    assert_eq!(batch::scan_videos(&one), vec![one.clone()]);
    // 不存在的路径返回空。
    assert!(batch::scan_videos(&dir.path().join("missing")).is_empty());
}

#[test]
fn serial_batch_processes_all_with_frame_and_file_progress() {
    let Some((ffmpeg, cfg)) = ready() else {
        return;
    };
    let dir = TempDir::new("serial");
    let inputs = make_samples(&ffmpeg, dir.path(), &["one.mp4", "two.mp4"]);
    let out_dir = dir.path().join("out");
    fs::create_dir_all(&out_dir).unwrap();
    let jobs = batch::plan_jobs(&inputs, &out_dir, "mp4");
    let cancel = CancelToken::new();

    let mut frames: HashMap<usize, (u64, u64)> = HashMap::new();
    let mut messages: Vec<String> = Vec::new();
    let summary = batch::run_batch(
        &jobs,
        &cfg,
        &cpu_params(&ffmpeg),
        1,
        &cancel,
        |index, done, total| {
            let entry = frames.entry(index).or_insert((0, total));
            entry.0 = entry.0.max(done);
            entry.1 = total;
        },
        |finished| messages.push(finished.message()),
    );

    assert_eq!(
        summary,
        BatchSummary {
            total: 2,
            ok: 2,
            fail: 0,
            cancelled: false
        }
    );
    assert_eq!(messages.len(), 2);
    for message in &messages {
        assert!(message.starts_with("完成："), "{message}");
        assert!(message.contains("libx264"), "{message}");
    }

    for job in &jobs {
        assert!(job.output.exists(), "输出不存在：{}", job.output.display());
        assert!(
            job.output
                .file_name()
                .unwrap()
                .to_string_lossy()
                .contains("_水印"),
            "命名规则不对：{}",
            job.output.display()
        );
        assert!(fs::metadata(&job.output).unwrap().len() > 1000);
        let meta = probe::probe(&ffmpeg, &job.output).expect("探测批量输出");
        assert!(meta.has_audio, "批量输出应保留音轨");
        assert_eq!(meta.frames, 12, "0.8s@15fps 应为 12 帧");
    }
    // 帧级进度：每个文件都推进到了总帧数。
    for index in 0..jobs.len() {
        let (done, total) = frames[&index];
        assert_eq!(done, total, "文件 {index} 帧进度未完成：{done}/{total}");
    }
}

#[test]
fn parallel_batch_matches_serial_output_bytes() {
    let Some((ffmpeg, cfg)) = ready() else {
        return;
    };
    let dir = TempDir::new("parallel");
    let inputs = make_samples(&ffmpeg, dir.path(), &["a.mp4", "b.mp4", "c.mp4"]);
    let serial_dir = dir.path().join("serial");
    let parallel_dir = dir.path().join("parallel");
    fs::create_dir_all(&serial_dir).unwrap();
    fs::create_dir_all(&parallel_dir).unwrap();
    let serial_jobs = batch::plan_jobs(&inputs, &serial_dir, "mp4");
    let parallel_jobs = batch::plan_jobs(&inputs, &parallel_dir, "mp4");

    let cancel = CancelToken::new();
    let serial = batch::run_batch(
        &serial_jobs,
        &cfg,
        &cpu_params(&ffmpeg),
        1,
        &cancel,
        |_, _, _| {},
        |_| {},
    );
    assert_eq!(serial.ok, 3);
    assert!(!serial.cancelled);

    let parallel_cancel = CancelToken::new();
    let parallel = batch::run_batch(
        &parallel_jobs,
        &cfg,
        &cpu_params(&ffmpeg),
        3,
        &parallel_cancel,
        |_, _, _| {},
        |_| {},
    );
    assert_eq!(parallel.ok, 3);
    assert!(!parallel.cancelled);

    for (serial_job, parallel_job) in serial_jobs.iter().zip(&parallel_jobs) {
        let a = fs::read(&serial_job.output).expect("读取串行批量输出");
        let b = fs::read(&parallel_job.output).expect("读取并行批量输出");
        assert_eq!(a, b, "串行/并行输出不一致：{}", serial_job.output.display());
    }
}

#[test]
fn cancel_from_frame_callback_aborts_and_leaves_no_outputs() {
    let Some((ffmpeg, cfg)) = ready() else {
        return;
    };
    for parallel in [1usize, 2] {
        let dir = TempDir::new(&format!("cancel{parallel}"));
        let inputs = make_samples(&ffmpeg, dir.path(), &["a.mp4", "b.mp4", "c.mp4"]);
        let out_dir = dir.path().join("out");
        fs::create_dir_all(&out_dir).unwrap();
        let jobs: Vec<Job> = batch::plan_jobs(&inputs, &out_dir, "mp4");
        let cancel = CancelToken::new();
        let cancel_in_callback = cancel.clone();
        let mut messages: Vec<String> = Vec::new();

        let summary = batch::run_batch(
            &jobs,
            &cfg,
            &cpu_params(&ffmpeg),
            parallel,
            &cancel,
            move |_index, done, _total| {
                if done >= 1 {
                    cancel_in_callback.cancel();
                }
            },
            |finished| messages.push(finished.message()),
        );

        assert!(summary.cancelled, "parallel={parallel} 应标记取消");
        assert_eq!((summary.ok, summary.fail), (0, 0), "parallel={parallel}");
        assert!(messages.is_empty(), "取消的文件不应回调：{messages:?}");
        for job in &jobs {
            assert!(
                !job.output.exists(),
                "parallel={parallel} 取消后不应留下输出：{}",
                job.output.display()
            );
        }
    }
}

#[test]
fn failed_files_are_reported_without_stopping_the_batch() {
    let Some((ffmpeg, cfg)) = ready() else {
        return;
    };
    let dir = TempDir::new("fail");
    let inputs = make_samples(&ffmpeg, dir.path(), &["ok1.mp4", "ok2.mp4"]);
    let out_dir = dir.path().join("out");
    fs::create_dir_all(&out_dir).unwrap();
    let planned = vec![
        inputs[0].clone(),
        dir.path().join("missing.mp4"),
        inputs[1].clone(),
    ];
    let jobs = batch::plan_jobs(&planned, &out_dir, "mp4");
    let cancel = CancelToken::new();
    let mut messages: Vec<String> = Vec::new();

    let summary = batch::run_batch(
        &jobs,
        &cfg,
        &cpu_params(&ffmpeg),
        1,
        &cancel,
        |_, _, _| {},
        |finished| messages.push(finished.message()),
    );

    assert_eq!(
        summary,
        BatchSummary {
            total: 3,
            ok: 2,
            fail: 1,
            cancelled: false
        }
    );
    let failed: Vec<&String> = messages
        .iter()
        .filter(|message| message.starts_with("失败："))
        .collect();
    assert_eq!(failed.len(), 1, "{messages:?}");
    assert!(failed[0].contains("missing.mp4"), "{messages:?}");
    assert_eq!(video_files(&out_dir).len(), 2, "成功文件应产出 2 个输出");
}
